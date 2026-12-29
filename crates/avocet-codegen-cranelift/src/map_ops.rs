//! Map staging-slot/canary, Map read/insert, and tagged/enum box emission helpers.

use std::collections::HashMap;

use avocet_hir::Ty;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    FuncRef, InstBuilder, MemFlags, StackSlotData, StackSlotKind, Type, Value, types,
};
use cranelift_frontend::FunctionBuilder;

use crate::meta::ProgramMeta;
use crate::runtime_abi::LocalRtRefs;
use crate::support::{ffi as jit_ffi, ownership as jit_ownership, values as jit_values};
use crate::value_ops::{
    clif_val_ty, float_to_word, load_layout_value, store_layout_value, zero_value,
};

/// Allocates an enum box and moves `payloads` into it at the offsets of its release plan. The box
/// starts zeroed, so the one zero word of a literal `none` is a whole `Id<T>?` payload.
pub(crate) fn emit_enum_box_new(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    layout: &avocet_mir::VariantBox,
    tag: i64,
    payloads: &[Value],
) -> Value {
    let tag = builder.ins().iconst(types::I64, tag);
    let words = builder
        .ins()
        .iconst(types::I64, (layout.size / 8 - 1) as i64);
    let call = builder.ins().call(rt.tagged_alloc, &[tag, words]);
    let boxed = builder.inst_results(call)[0];
    for (&value, &(offset, _)) in payloads.iter().zip(&layout.fields) {
        builder
            .ins()
            .store(MemFlags::new(), value, boxed, offset as i32);
    }
    boxed
}

pub(crate) enum MapReadMode<'a> {
    Index {
        missing_trap: i64,
        ret_clif_ty: Type,
    },
    Optional {
        runtime_fn: &'static str,
        result_ty: &'a Ty,
        ret_clif_ty: Type,
    },
}

pub(crate) fn emit_tagged_box_new(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    box_size: i64,
    tag: i64,
    value: Value,
) -> Value {
    let tag = builder.ins().iconst(types::I64, tag);
    if box_size <= 16 {
        let payload = float_to_word(builder, value);
        let call = builder.ins().call(rt.tagged_new1, &[tag, payload]);
        builder.inst_results(call)[0]
    } else {
        let arity = builder.ins().iconst(types::I64, (box_size - 8) / 8);
        let call = builder.ins().call(rt.tagged_alloc, &[tag, arity]);
        let boxed = builder.inst_results(call)[0];
        if builder.func.dfg.value_type(value) == types::I128 {
            builder.ins().store(MemFlags::new(), value, boxed, 8);
        } else {
            let payload = float_to_word(builder, value);
            builder.ins().store(MemFlags::new(), payload, boxed, 8);
        }
        boxed
    }
}

pub(crate) fn emit_map_make_some(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    meta: &ProgramMeta<'_>,
    result_ty: &Ty,
    value: Value,
) -> Value {
    if jit_ffi::is_niche_optional(result_ty) {
        value
    } else {
        let box_size = jit_ownership::tagged_box_size(meta, result_ty).unwrap_or(16);
        emit_tagged_box_new(builder, rt, box_size, 1, value)
    }
}

#[allow(clippy::too_many_arguments)]
const MAP_SLOT_CANARY_LEAD: i64 = 0xA5A5_A5A5_A5A5_A5A5u64 as i64;
const MAP_SLOT_CANARY_TRAIL: i64 = 0x5A5A_5A5A_5A5A_5A5Au64 as i64;

/// Test-only Cranelift stack-slot canary & poisoning mode (`0.1.5-w9`).
/// When unset (default), Map staging slots have zero extra size or instructions.
pub(crate) fn map_slot_canary_enabled() -> bool {
    std::env::var("AVOCET_MAP_SLOT_CANARY").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Allocates a Map value staging stack slot. When `AVOCET_MAP_SLOT_CANARY=1`, surrounds the
/// `layout.size`-byte payload with 8-byte leading/trailing canaries and poisons payload bytes
/// with `0xA5` so over-wide stores, over-wide loads, or runtime overruns are caught immediately.
pub(crate) fn create_map_value_staging_slot(
    builder: &mut FunctionBuilder<'_>,
    layout: &avocet_hir::MemoryLayout,
    ptr_ty: Type,
) -> (Value, bool) {
    if !map_slot_canary_enabled() {
        let (slot_size, slot_align) = (
            layout.size.max(1) as u32,
            layout.align.trailing_zeros() as u8,
        );
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            slot_size,
            slot_align,
        ));
        return (builder.ins().stack_addr(ptr_ty, slot, 0), false);
    }
    let payload_off = layout.align.max(8) as u32;
    let total_size = payload_off + (layout.size as u32) + 8;
    let slot_align = layout.align.max(8).trailing_zeros() as u8;
    let slot = builder.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        total_size,
        slot_align,
    ));
    let payload_ptr = builder.ins().stack_addr(ptr_ty, slot, payload_off as i32);
    let lead = builder.ins().iconst(types::I64, MAP_SLOT_CANARY_LEAD);
    let trail = builder.ins().iconst(types::I64, MAP_SLOT_CANARY_TRAIL);
    let poison = builder.ins().iconst(types::I8, 0xA5u8 as i64);
    builder.ins().store(MemFlags::new(), lead, payload_ptr, -8);
    for byte_off in 0..layout.size {
        builder
            .ins()
            .store(MemFlags::new(), poison, payload_ptr, byte_off as i32);
    }
    builder
        .ins()
        .store(MemFlags::new(), trail, payload_ptr, layout.size as i32);
    (payload_ptr, true)
}

pub(crate) fn emit_verify_map_slot_canary(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    payload_ptr: Value,
    payload_size: usize,
    ret_clif_ty: Option<Type>,
) {
    let lead_val = builder
        .ins()
        .load(types::I64, MemFlags::new(), payload_ptr, -8);
    let trail_val = builder.ins().load(
        types::I64,
        MemFlags::new(),
        payload_ptr,
        payload_size as i32,
    );
    let lead_ok = builder
        .ins()
        .icmp_imm(IntCC::Equal, lead_val, MAP_SLOT_CANARY_LEAD);
    let trail_ok = builder
        .ins()
        .icmp_imm(IntCC::Equal, trail_val, MAP_SLOT_CANARY_TRAIL);
    let both_ok = builder.ins().band(lead_ok, trail_ok);
    let ok_bb = builder.create_block();
    let bad_bb = builder.create_block();
    builder.ins().brif(both_ok, ok_bb, &[], bad_bb, &[]);
    builder.switch_to_block(bad_bb);
    let trap_id = builder.ins().iconst(
        types::I64,
        avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
    );
    builder.ins().call(rt.trap, &[trap_id]);
    if let Some(ty) = ret_clif_ty {
        let zero = zero_value(builder, ty);
        builder.ins().return_(&[zero]);
    } else {
        builder.ins().jump(ok_bb, &[]);
    }
    builder.switch_to_block(ok_bb);
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_map_read(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    core_refs: &HashMap<&str, FuncRef>,
    meta: &ProgramMeta<'_>,
    map: Value,
    key: Value,
    value_ty: &Ty,
    mode: MapReadMode<'_>,
    ptr_ty: Type,
) -> Result<Value, String> {
    let plan = meta
        .plan_release(value_ty)
        .map_err(|error| format!("unsupported Map value {error}"))?;
    let layout = &plan.root().layout;
    let (out, canary) = create_map_value_staging_slot(builder, layout, ptr_ty);
    let found_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 1, 0));
    let found_out = builder.ins().stack_addr(ptr_ty, found_slot, 0);
    let runtime_fn = match mode {
        MapReadMode::Index { .. } => "avocet_map_get_owned_v1",
        MapReadMode::Optional { runtime_fn, .. } => runtime_fn,
    };
    let call = builder
        .ins()
        .call(core_refs[runtime_fn], &[map, key, out, found_out]);
    let status = builder.inst_results(call)[0];
    let succeeded = builder.ins().icmp_imm(IntCC::Equal, status, 0);
    let ok = builder.create_block();
    let failed = builder.create_block();
    builder.ins().brif(succeeded, ok, &[], failed, &[]);
    builder.switch_to_block(failed);
    let trap_id = builder.ins().iconst(
        types::I64,
        avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
    );
    builder.ins().call(rt.trap, &[trap_id]);
    let ret_clif_ty = match mode {
        MapReadMode::Index { ret_clif_ty, .. } | MapReadMode::Optional { ret_clif_ty, .. } => {
            ret_clif_ty
        }
    };
    let zero = zero_value(builder, ret_clif_ty);
    builder.ins().return_(&[zero]);
    builder.switch_to_block(ok);
    if canary {
        emit_verify_map_slot_canary(builder, rt, out, layout.size, Some(ret_clif_ty));
    }
    let found = builder.ins().stack_load(types::I8, found_slot, 0);
    match mode {
        MapReadMode::Index { missing_trap, .. } => {
            let present = builder.create_block();
            let absent = builder.create_block();
            builder.ins().brif(found, present, &[], absent, &[]);
            builder.switch_to_block(absent);
            let trap = builder.ins().iconst(types::I64, missing_trap);
            builder.ins().call(rt.trap, &[trap]);
            let zero = zero_value(builder, ret_clif_ty);
            builder.ins().return_(&[zero]);
            builder.switch_to_block(present);
            Ok(load_layout_value(builder, out, 0, value_ty))
        }
        MapReadMode::Optional { result_ty, .. } => {
            let map_result_ty = clif_val_ty(result_ty);
            let has_value = builder.create_block();
            let no_value = builder.create_block();
            let join = builder.create_block();
            builder.append_block_param(join, map_result_ty);
            builder.ins().brif(found, has_value, &[], no_value, &[]);
            builder.switch_to_block(has_value);
            let value = load_layout_value(builder, out, 0, value_ty);
            let some = emit_map_make_some(builder, rt, meta, result_ty, value);
            builder.ins().jump(join, &[some]);
            builder.switch_to_block(no_value);
            let none = zero_value(builder, map_result_ty);
            builder.ins().jump(join, &[none]);
            builder.switch_to_block(join);
            Ok(builder.block_params(join)[0])
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_map_insert_owned(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    core_refs: &HashMap<&str, FuncRef>,
    meta: &ProgramMeta<'_>,
    map: Value,
    key: Value,
    val: Value,
    value_ty: &Ty,
    ptr_ty: Type,
) -> Result<(), String> {
    let plan = meta
        .plan_release(value_ty)
        .map_err(|error| format!("unsupported Map value {error}"))?;
    let layout = &plan.root().layout;
    let val = jit_values::coerce_arg(builder, val, value_ty);
    let (value_ptr, canary) = create_map_value_staging_slot(builder, layout, ptr_ty);
    store_layout_value(builder, val, value_ptr, 0, value_ty);
    if canary {
        emit_verify_map_slot_canary(builder, rt, value_ptr, layout.size, None);
    }
    let call = builder.ins().call(
        core_refs["avocet_map_insert_owned_v1"],
        &[map, key, value_ptr],
    );
    let status = builder.inst_results(call)[0];
    let succeeded = builder.ins().icmp_imm(IntCC::Equal, status, 0);
    let inserted = builder.create_block();
    let failed = builder.create_block();
    builder.ins().brif(succeeded, inserted, &[], failed, &[]);
    builder.switch_to_block(failed);
    let trap_id = builder.ins().iconst(
        types::I64,
        avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
    );
    builder.ins().call(rt.trap, &[trap_id]);
    builder.ins().jump(inserted, &[]);
    builder.switch_to_block(inserted);
    if canary {
        emit_verify_map_slot_canary(builder, rt, value_ptr, layout.size, None);
    }
    Ok(())
}
