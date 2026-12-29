//! Local variable access, place/operand evaluation, MVS copy-on-write, async frame reload,
//! `mut` argument spill/write-back, value drop, and compound assignment helpers for native CFG
//! lowering.

use std::collections::HashMap;

use avocet_hir::Ty;
use avocet_hir::const_eval::{parse_float_literal, parse_int_literal};
use avocet_mir::{MirCfgArg, MirInst, MirOperand, MirPlace};
use avocet_parser::{AssignOp, BinaryOp};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    InstBuilder, MemFlags, StackSlot, StackSlotData, StackSlotKind, Value, types,
};
use cranelift_frontend::FunctionBuilder;

use crate::checked_ops::{emit_cfg_binop, emit_cfg_bitop, emit_checked_integer_binop};
use crate::map_ops::{MapReadMode, emit_map_read};
use crate::meta::target_type_name;
use crate::strings::LocalStringSource;
use crate::support::{cow as jit_cow, ownership as jit_ownership, values as jit_values};
use crate::value_ops::{
    clif_val_ty, list_elem_addr, list_element_stride, load_elem_word, load_layout_value,
    word_to_value, zero_value,
};

use super::slots::ValueSlot;
use super::state::{AsyncResumeState, BodyBindings, BodyConfig, BodyRefs, TrapPlan};

/// Reads the current value of local `id`, loading from its `ffi.addr_of` stack slot and
/// re-extending narrow C scalar locals when needed.
pub(super) fn read_local(
    builder: &mut FunctionBuilder<'_>,
    bindings: &BodyBindings<'_>,
    id: usize,
) -> Value {
    let local = &bindings.locals[&id];
    if let Some(&slot) = bindings.addr_of_slots.get(&id) {
        let value = builder.ins().stack_load(local.clif_ty, slot, 0);
        if let Some(ty) = bindings.addr_of_narrow.get(&id) {
            let narrow = match ty {
                Ty::I8 | Ty::U8 => types::I8,
                Ty::I16 | Ty::U16 => types::I16,
                Ty::I32 | Ty::U32 => types::I32,
                _ => unreachable!(),
            };
            let value = builder.ins().ireduce(narrow, value);
            if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32) {
                builder.ins().sextend(types::I64, value)
            } else {
                builder.ins().uextend(types::I64, value)
            }
        } else {
            value
        }
    } else {
        local.read(builder)
    }
}

/// Writes `val` to local `id`, storing into its `ffi.addr_of` stack slot when present.
pub(super) fn write_local(
    builder: &mut FunctionBuilder<'_>,
    bindings: &BodyBindings<'_>,
    id: usize,
    val: Value,
) {
    if let Some(&slot) = bindings.addr_of_slots.get(&id) {
        builder.ins().stack_store(val, slot, 0);
    } else {
        bindings.locals[&id].write(builder, val);
    }
}

/// Reloads every live local and temporary from an async poll coroutine frame.
pub(super) fn reload_frame(builder: &mut FunctionBuilder<'_>, async_state: &AsyncResumeState<'_>) {
    for &(var, ty, offset) in &async_state.frame_vars {
        let value = builder
            .ins()
            .load(ty, MemFlags::new(), async_state.frame, offset);
        builder.def_var(var, value);
    }
}

/// Stores the final value of every `mut` parameter back into its caller-provided slot.
pub(super) fn write_back(builder: &mut FunctionBuilder<'_>, bindings: &BodyBindings<'_>) {
    for &(id, ptr, offset) in &bindings.mut_params {
        let value = read_local(builder, bindings, id);
        builder.ins().store(MemFlags::new(), value, ptr, offset);
    }
}

/// Releases one reference to `val`, a heap value of type `ty`, using the shared `ReleasePlan`
/// (fast inline paths for `str`, runtime handles, and scalar/string lists; module-cached
/// `ReleasePlan` release functions for all boxes and nested/generic lists).
pub(super) fn emit_value_drop(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    val: Value,
    ty: &Ty,
) {
    if !avocet_mir::needs_rc(ty) {
        return;
    }
    if let Some(&drop_fn) = refs.planned_drops.get(&ty.to_string()) {
        builder.ins().call(drop_fn, &[val]);
        return;
    }
    if let Some(symbol) = jit_values::drop_symbol(config.meta, ty) {
        builder.ins().call(refs.core_refs[symbol], &[val]);
        return;
    }
    if *ty == Ty::Str {
        builder.ins().call(refs.rt.str_drop, &[val]);
        return;
    }
    if let Ty::List(elem) = ty {
        if **elem == Ty::Str {
            builder.ins().call(refs.rt.list_drop_str, &[val]);
            return;
        }
        if !avocet_mir::needs_rc(elem) {
            builder.ins().call(refs.rt.list_drop, &[val]);
            return;
        }
        if let Ty::List(inner) = elem.as_ref()
            && (**inner == Ty::Str || !avocet_mir::needs_rc(inner))
        {
            let strings = builder
                .ins()
                .iconst(types::I8, i64::from(**inner == Ty::Str));
            builder.ins().call(refs.rt.list_drop_lists, &[val, strings]);
            return;
        }
    }
    unreachable!("missing ReleasePlan drop function for managed type '{ty}'");
}

/// Evaluates the arithmetic or bitwise operation for a non-shift `MirInst::CompoundAssign`.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_compound<'a>(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'a>,
    refs: &BodyRefs,
    trap_plan: &TrapPlan<'a>,
    inst: &'a MirInst,
    op: AssignOp,
    lhs: Value,
    rhs: Value,
    ty: &Ty,
) -> Result<Value, String> {
    let binary = match op {
        AssignOp::AddAssign => BinaryOp::Add,
        AssignOp::SubAssign => BinaryOp::Sub,
        AssignOp::MulAssign => BinaryOp::Mul,
        AssignOp::DivAssign => BinaryOp::Div,
        AssignOp::ModAssign => BinaryOp::Mod,
        AssignOp::BitAndAssign => BinaryOp::BitAnd,
        AssignOp::BitXorAssign => BinaryOp::BitXor,
        AssignOp::BitOrAssign => BinaryOp::BitOr,
        AssignOp::ShlAssign => BinaryOp::Shl,
        AssignOp::ShrAssign => BinaryOp::Shr,
        _ => return Err("unsupported CFG compound assignment operator".to_string()),
    };
    if ty.is_int()
        && matches!(
            binary,
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
        )
    {
        return Ok(emit_checked_integer_binop(
            builder,
            refs.rt.trap,
            refs.rt.riscv64,
            config.ret_clif_ty,
            binary,
            lhs,
            rhs,
            *ty == Ty::U64,
            trap_plan.arithmetic(inst),
            trap_plan.division(inst),
        ));
    }
    if ty.is_int() {
        return Ok(emit_cfg_bitop(builder, binary, lhs, rhs, ty));
    }
    emit_cfg_binop(builder, binary, lhs, rhs, ty.is_float())
}

/// Passes `mut` arguments by address. A binding is copied into a fresh stack slot whose address
/// replaces its value, and [`reload_mut_args`] copies the callee's writes back; MVS gives the
/// callee exclusive access, so nothing observes the copy in between. A field or element that
/// holds a heap value already has an address, in `addresses`.
pub(super) fn spill_mut_args<'b>(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    bindings: &'b BodyBindings<'_>,
    args: &[MirCfgArg],
    values: &mut [(Value, Ty)],
    addresses: &HashMap<usize, Value>,
) -> Result<Vec<(&'b ValueSlot, StackSlot)>, String> {
    let mut spills = Vec::new();
    for (i, (arg, value)) in args.iter().zip(values.iter_mut()).enumerate() {
        if !arg.pass_by_mut {
            continue;
        }
        if let Some(&address) = addresses.get(&i) {
            value.0 = address;
            continue;
        }
        let binding = match &arg.operand {
            MirOperand::Place(MirPlace::Local { id, .. }) => {
                if let Some(&slot) = bindings.addr_of_slots.get(&id.0) {
                    value.0 = builder.ins().stack_addr(config.ptr_ty, slot, 0);
                    continue;
                }
                &bindings.locals[&id.0]
            }
            MirOperand::Place(MirPlace::Temp(id)) => &bindings.temps[id.0],
            other => return Err(format!("unsupported native 'mut' argument {other}")),
        };
        // An `Id<T>` takes two words.
        let size = binding.clif_ty.bytes().max(8);
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            size,
            3,
        ));
        builder.ins().stack_store(value.0, slot, 0);
        value.0 = builder.ins().stack_addr(config.ptr_ty, slot, 0);
        spills.push((binding, slot));
    }
    Ok(spills)
}

/// Reads back the `mut` arguments [`spill_mut_args`] passed by address.
pub(super) fn reload_mut_args(
    builder: &mut FunctionBuilder<'_>,
    spills: &[(&ValueSlot, StackSlot)],
) {
    for &(binding, slot) in spills {
        let value = builder.ins().stack_load(binding.clif_ty, slot, 0);
        binding.write(builder, value);
    }
}

/// `list[index]` of a list or map value already loaded, such as the field in `r.items[0]`.
#[allow(clippy::too_many_arguments)]
fn index_list(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    list: Value,
    ty: &Ty,
    index: &MirOperand,
    site: (u32, u32),
) -> Result<(Value, Ty), String> {
    if let Ty::Map { value, .. } = ty {
        let index = match index {
            MirOperand::ConstInt(raw) => builder.ins().iconst(types::I64, parse_int_literal(raw)?),
            MirOperand::ConstStr(s) => strings.emit_static_string(builder, config.ptr_ty, s)?,
            MirOperand::ConstBool(value) => builder.ins().iconst(types::I64, i64::from(*value)),
            MirOperand::Place(MirPlace::Local { id, .. }) => read_local(builder, bindings, id.0),
            MirOperand::Place(MirPlace::Temp(id)) => bindings.temps[id.0].read(builder),
            other => return Err(format!("unsupported CFG map index {other}")),
        };
        let result = emit_map_read(
            builder,
            &refs.rt,
            &refs.core_refs,
            config.meta,
            list,
            index,
            value,
            MapReadMode::Index {
                missing_trap: avocet_rt::aot::AotTrapKind::MapKeyNotFound.with_id(0),
                ret_clif_ty: config.ret_clif_ty,
            },
            config.ptr_ty,
        )?;
        return Ok((result, value.as_ref().clone()));
    }
    let Ty::List(elem) = ty else {
        return Err("unsupported CFG list index".to_string());
    };
    let index = match index {
        MirOperand::ConstInt(raw) => builder.ins().iconst(types::I64, parse_int_literal(raw)?),
        MirOperand::Place(MirPlace::Local { id, .. }) => read_local(builder, bindings, id.0),
        MirOperand::Place(MirPlace::Temp(id)) => bindings.temps[id.0].read(builder),
        other => return Err(format!("unsupported CFG list index {other}")),
    };
    // The header and buffer are read inline, as `avocet_list_len` and
    // `avocet_list_get[_bytes]` would: a null list has no elements, and the
    // unsigned comparison rejects negative i64 indices as well.
    let pass = builder.create_block();
    let present = builder.create_block();
    let fail = builder.create_block();
    builder.append_block_param(fail, types::I64);
    builder.set_cold_block(fail);
    let no_elements = builder.ins().iconst(types::I64, 0);
    builder.ins().brif(list, present, &[], fail, &[no_elements]);
    builder.switch_to_block(present);
    let len = builder.ins().load(
        types::I64,
        MemFlags::trusted(),
        list,
        avocet_rt::AVOCET_LIST_LEN_OFFSET as i32,
    );
    let valid = builder.ins().icmp(IntCC::UnsignedLessThan, index, len);
    builder.ins().brif(valid, pass, &[], fail, &[len]);
    builder.switch_to_block(fail);
    let len = builder.block_params(fail)[0];
    let line = builder.ins().iconst(types::I32, i64::from(site.0));
    let col = builder.ins().iconst(types::I32, i64::from(site.1));
    builder
        .ins()
        .call(refs.rt.list_bounds, &[index, len, line, col]);
    if let Some(id) = config.bounds_id {
        let id = builder.ins().iconst(types::I64, i64::from(id));
        builder.ins().call(refs.rt.trap, &[id]);
    }
    let zero = zero_value(builder, config.ret_clif_ty);
    builder.ins().return_(&[zero]);
    builder.switch_to_block(pass);
    let stride = list_element_stride(elem, config.meta.structs);
    let data = builder.ins().load(
        config.ptr_ty,
        MemFlags::trusted(),
        list,
        avocet_rt::AVOCET_LIST_DATA_OFFSET as i32,
    );
    let addr = list_elem_addr(builder, data, index, stride);
    let value = if stride > 8 {
        builder
            .ins()
            .load(clif_val_ty(elem), MemFlags::new(), addr, 0)
    } else {
        let bits = load_elem_word(builder, addr, stride);
        word_to_value(builder, bits, elem)
    };
    Ok((value, elem.as_ref().clone()))
}

/// Resolves the receiver path before checking the final index.
#[allow(clippy::too_many_arguments)]
fn eval_index(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    base: &MirPlace,
    index: &MirOperand,
    site: (u32, u32),
) -> Result<(Value, Ty), String> {
    // `p.pts[i]`, `cubes[i][j][k]`, `maps[i]["a"]`: replay field and index steps
    // from the root binding before evaluating the final index.
    enum IndexStep<'s> {
        Field(&'s str),
        Index(&'s MirOperand, (u32, u32)),
    }
    let mut steps = Vec::new();
    let mut root = base;
    loop {
        match root {
            MirPlace::Field { base, field } => {
                steps.push(IndexStep::Field(field.as_str()));
                root = base.as_ref();
            }
            MirPlace::Index { base, index, site } => {
                steps.push(IndexStep::Index(index.as_ref(), *site));
                root = base.as_ref();
            }
            _ => break,
        }
    }
    let (mut list, mut list_ty) = match root {
        MirPlace::Local { id, .. } => (
            read_local(builder, bindings, id.0),
            bindings.locals[&id.0].ty.clone(),
        ),
        MirPlace::Temp(id) => (
            bindings.temps[id.0].read(builder),
            bindings.temps[id.0].ty.clone(),
        ),
        _ => return Err("unsupported CFG list base".to_string()),
    };
    // Each intermediate `map[k]` lookup returns an owned copy that must be released
    // once the final element read completes (matching `eval_field`).
    let mut owned_intermediates: Vec<(Value, Ty)> = Vec::new();
    for step in steps.into_iter().rev() {
        match step {
            IndexStep::Field(field) => {
                let (offset, fty) = config
                    .meta
                    .record_slot(&list_ty, field)
                    .ok_or_else(|| format!("unknown field '{field}' in CFG list base"))?;
                list = load_layout_value(builder, list, offset as i32, &fty);
                list_ty = fty;
            }
            IndexStep::Index(idx, step_site) => {
                let from_map = matches!(list_ty, Ty::Map { .. });
                let (elem_val, elem_ty) = index_list(
                    builder, config, refs, bindings, strings, list, &list_ty, idx, step_site,
                )?;
                if from_map && avocet_mir::needs_rc(&elem_ty) {
                    owned_intermediates.push((elem_val, elem_ty.clone()));
                }
                list = elem_val;
                list_ty = elem_ty;
            }
        }
    }
    let result = index_list(
        builder, config, refs, bindings, strings, list, &list_ty, index, site,
    )?;
    for (val, ty) in owned_intermediates.into_iter().rev() {
        emit_value_drop(builder, config, refs, val, &ty);
    }
    Ok(result)
}

/// `r.size.x`, `xs[i].name`: a field at the end of a path of records.
fn eval_field(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    base: &MirPlace,
    field: &str,
) -> Result<(Value, Ty), String> {
    // `r.size.x`: load each record on the path from the root binding.
    let mut path = Vec::new();
    let mut root = base;
    while let MirPlace::Field { base, field } = root {
        path.push(field.as_str());
        root = base.as_ref();
    }
    let owned_index_base = matches!(root, MirPlace::Index { base, .. }
        if matches!(jit_ownership::cfg_place_ty(config.cfg, config.meta, base), Some(Ty::Map { .. })));
    let (mut base_ptr, mut base_ty) = match root {
        MirPlace::Local { id, .. } => (
            read_local(builder, bindings, id.0),
            bindings.locals[&id.0].ty.clone(),
        ),
        MirPlace::Temp(tid) => {
            let temp = &bindings.temps[tid.0];
            (temp.read(builder), temp.ty.clone())
        }
        // `xs[i].name`: a field of a record element.
        MirPlace::Index { base, index, site } => eval_index(
            builder,
            config,
            refs,
            bindings,
            strings,
            base.as_ref(),
            index,
            *site,
        )?,
        other => {
            return Err(format!("unsupported CFG field base: {other}"));
        }
    };
    // `map[key]` is an owned copy (`avocet_map_get_owned_v1`). The Map place still holds
    // its value, so what the projection reads stays alive once the copy is released.
    let owned_root =
        (owned_index_base && avocet_mir::needs_rc(&base_ty)).then(|| (base_ptr, base_ty.clone()));
    let release_root = |builder: &mut FunctionBuilder<'_>| {
        if let Some((root, root_ty)) = &owned_root {
            emit_value_drop(builder, config, refs, *root, root_ty);
        }
    };
    for step in path.into_iter().rev() {
        let sname = target_type_name(&base_ty);
        let (field_offset, fty) = config
            .meta
            .record_slot(&base_ty, step)
            .ok_or_else(|| format!("unknown field '{sname}.{step}' in CFG"))?;
        base_ptr = load_layout_value(builder, base_ptr, field_offset as i32, &fty);
        base_ty = fty.clone();
    }
    let sname = target_type_name(&base_ty);
    // The low half of `Id<T>` packs `(generation << 32) | index`.
    if jit_ownership::arena_id(&base_ty) {
        let val = match field {
            "index" => {
                let raw = builder.ins().ireduce(types::I64, base_ptr);
                builder.ins().band_imm(raw, u32::MAX as i64)
            }
            "generation" => {
                let shifted = builder.ins().ushr_imm(base_ptr, 32);
                let raw = builder.ins().ireduce(types::I64, shifted);
                builder.ins().band_imm(raw, u32::MAX as i64)
            }
            other => return Err(format!("unknown arena handle field '{other}'")),
        };
        return Ok((val, Ty::I64));
    }
    if field == "len" {
        let function = match base_ty {
            Ty::Str => Some(refs.rt.str_len),
            Ty::List(_) => Some(refs.rt.list_len),
            Ty::Map { .. } => Some(refs.core_refs["avocet_map_len"]),
            _ => None,
        };
        if let Some(function) = function {
            let call = builder.ins().call(function, &[base_ptr]);
            let len = builder.inst_results(call)[0];
            release_root(builder);
            return Ok((len, Ty::I64));
        }
    }
    if let Ty::Tuple(elems) = &base_ty
        && let Some(ety) = field.parse::<usize>().ok().and_then(|i| {
            elems.get(i).and_then(|ety| {
                config
                    .meta
                    .record_slot(&base_ty, field)
                    .map(|(offset, _)| (offset, ety))
            })
        })
    {
        let (offset, ety) = ety;
        let val = load_layout_value(builder, base_ptr, offset as i32, ety);
        release_root(builder);
        if jit_ownership::narrow_int(ety) {
            return Ok((val, Ty::I64));
        }
        return Ok((val, ety.clone()));
    }
    let (field_offset, fty) = config
        .meta
        .record_slot(&base_ty, field)
        .ok_or_else(|| format!("unknown field '{sname}.{field}' in FBIP"))?;
    let offset = field_offset as i32;
    let val = load_layout_value(builder, base_ptr, offset, &fty);
    release_root(builder);
    // A narrow field is read into a word (see `cfg_body_supported`).
    if jit_ownership::narrow_int(&fty) {
        return Ok((val, Ty::I64));
    }
    Ok((val, fty.clone()))
}

/// Evaluates any MIR place to its Cranelift value and HIR type.
pub(super) fn eval_place(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    place: &MirPlace,
) -> Result<(Value, Ty), String> {
    match place {
        MirPlace::Local { id, .. } => Ok((
            read_local(builder, bindings, id.0),
            bindings.locals[&id.0].ty.clone(),
        )),
        MirPlace::Temp(tid) => {
            let temp = &bindings.temps[tid.0];
            Ok((temp.read(builder), temp.ty.clone()))
        }
        MirPlace::ReturnSlot => Ok((
            builder.use_var(bindings.ret_var),
            config.cfg.return_type.clone(),
        )),
        MirPlace::Field { base, field } => {
            eval_field(builder, config, refs, bindings, strings, base, field)
        }
        // `r.items[i]`: an element of a list field.
        MirPlace::Index { base, index, site } => {
            eval_index(builder, config, refs, bindings, strings, base, index, *site)
        }
    }
}

/// Evaluates any MIR operand to its Cranelift value and HIR type.
pub(super) fn eval_op(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    op: &MirOperand,
) -> Result<(Value, Ty), String> {
    match op {
        MirOperand::Place(p) => eval_place(builder, config, refs, bindings, strings, p),
        MirOperand::ConstInt(s) => Ok((
            builder.ins().iconst(types::I64, parse_int_literal(s)?),
            Ty::I64,
        )),
        MirOperand::ConstU64(s) => Ok((
            builder.ins().iconst(types::I64, parse_int_literal(s)?),
            Ty::U64,
        )),
        MirOperand::ConstFloat(s) => Ok((
            builder.ins().f64const(parse_float_literal::<f64>(s)?),
            Ty::F64,
        )),
        MirOperand::ConstFloat32(s) => Ok((
            builder.ins().f32const(parse_float_literal::<f32>(s)?),
            Ty::F32,
        )),
        MirOperand::ConstBool(b) => Ok((builder.ins().iconst(types::I64, i64::from(*b)), Ty::Bool)),
        MirOperand::ConstNone | MirOperand::ConstUnit => {
            Ok((builder.ins().iconst(types::I64, 0), Ty::I64))
        }
        MirOperand::ConstStr(s) => Ok((
            strings.emit_static_string(builder, config.ptr_ty, s)?,
            Ty::Str,
        )),
        // Only reaches here as the owned argument of `Some`/`Ok`/`Err`.
        MirOperand::EnumVariant { name, .. } => {
            let (enum_name, variant) = name
                .rsplit_once('.')
                .ok_or_else(|| format!("malformed enum variant '{name}'"))?;
            let (tag, _) = config
                .meta
                .enum_variant_tag(None, enum_name, variant)
                .ok_or_else(|| format!("unknown enum variant '{name}'"))?;
            let tag = builder.ins().iconst(types::I64, tag);
            let arity = builder.ins().iconst(types::I64, 0);
            let call = builder.ins().call(refs.rt.tagged_alloc, &[tag, arity]);
            let ty = Ty::Named {
                name: enum_name.to_string(),
                args: Vec::new(),
            };
            Ok((builder.inst_results(call)[0], ty))
        }
        other => Err(format!("unsupported operand in FBIP CFG: {other}")),
    }
}

/// The address of each heap field or element passed by `mut`. Copy-on-write has run and
/// evaluating the arguments checked the indexes, so the call updates it in place.
pub(super) fn mut_arg_addresses(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    args: &[MirCfgArg],
) -> Result<HashMap<usize, Value>, String> {
    let mut addresses = HashMap::new();
    for (i, arg) in args.iter().enumerate().filter(|(_, arg)| arg.pass_by_mut) {
        let address = match &arg.operand {
            MirOperand::Place(MirPlace::Field { base, field }) => {
                let (record, ty) = eval_place(builder, config, refs, bindings, strings, base)?;
                let (offset, _) = config
                    .meta
                    .record_slot(&ty, field)
                    .ok_or_else(|| format!("unknown field '{field}' of {ty}"))?;
                builder.ins().iadd_imm(record, offset as i64)
            }
            MirOperand::Place(MirPlace::Index { base, index, .. }) => {
                let (list, ty) = eval_place(builder, config, refs, bindings, strings, base)?;
                let Ty::List(elem) = ty else {
                    return Err(format!("unsupported native 'mut' element of {ty}"));
                };
                let (index, _) = eval_op(builder, config, refs, bindings, strings, index)?;
                let data = builder.ins().load(
                    config.ptr_ty,
                    MemFlags::trusted(),
                    list,
                    avocet_rt::AVOCET_LIST_DATA_OFFSET as i32,
                );
                list_elem_addr(
                    builder,
                    data,
                    index,
                    list_element_stride(&elem, config.meta.structs),
                )
            }
            _ => continue,
        };
        addresses.insert(i, address);
    }
    Ok(addresses)
}

/// MVS copy-on-write: before an in-place update writes into the record, tuple, list or
/// pool in `place`, a shared one is replaced by a copy of its own (`avocet_mir::uniqueness`).
pub(super) fn emit_make_unique(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    bindings: &BodyBindings<'_>,
    strings: &mut LocalStringSource<'_>,
    place: &MirPlace,
) -> Result<(), String> {
    let (old, ty) = eval_place(builder, config, refs, bindings, strings, place)?;
    let (_, done) = jit_cow::branch_if_shared(builder, old);
    let copy = jit_cow::copy_value(
        builder,
        &refs.rt,
        &refs.cow,
        config.meta,
        old,
        &ty,
        config.ret_clif_ty,
        |builder| emit_value_drop(builder, config, refs, old, &ty),
    )?;
    match place {
        MirPlace::Local { id, .. } => write_local(builder, bindings, id.0, copy),
        MirPlace::Temp(id) => bindings.temps[id.0].write(builder, copy),
        MirPlace::Field { base, field } => {
            let (record, record_ty) = eval_place(builder, config, refs, bindings, strings, base)?;
            let offset = config
                .meta
                .record_slot(&record_ty, field)
                .map(|(offset, _)| offset)
                .ok_or_else(|| format!("unknown field '{field}' of {record_ty}"))?;
            builder
                .ins()
                .store(MemFlags::new(), copy, record, offset as i32);
        }
        MirPlace::Index { base, index, .. } => {
            let (list, _) = eval_place(builder, config, refs, bindings, strings, base)?;
            let index = match index.as_ref() {
                MirOperand::ConstInt(raw) => {
                    builder.ins().iconst(types::I64, parse_int_literal(raw)?)
                }
                MirOperand::Place(p) => eval_place(builder, config, refs, bindings, strings, p)?.0,
                other => return Err(format!("unsupported copy-on-write index {other}")),
            };
            let Ty::List(elem_ty) = jit_ownership::cfg_place_ty(config.cfg, config.meta, base)
                .unwrap_or(Ty::List(Box::new(Ty::I64)))
            else {
                return Err("indexed copy-on-write base is not a list".into());
            };
            let stride = list_element_stride(&elem_ty, config.meta.structs);
            if stride > 8 {
                let slot = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    stride as u32,
                    3,
                ));
                builder.ins().stack_store(copy, slot, 0);
                let value_ptr = builder.ins().stack_addr(config.ptr_ty, slot, 0);
                let size = builder.ins().iconst(types::I64, stride as i64);
                builder
                    .ins()
                    .call(refs.rt.list_set_bytes, &[list, index, value_ptr, size]);
            } else {
                builder.ins().call(refs.rt.list_set, &[list, index, copy]);
            }
        }
        MirPlace::ReturnSlot => {
            return Err("copy-on-write of the return slot".to_string());
        }
    }
    builder.ins().jump(done, &[]);
    builder.switch_to_block(done);
    Ok(())
}
