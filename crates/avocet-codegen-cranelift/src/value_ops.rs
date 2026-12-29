//! Value representation, layout loads/stores, list addressing, and equality helpers.

use avocet_hir::{HirStruct, Ty};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    FuncRef, InstBuilder, MemFlags, StackSlotData, StackSlotKind, Type, Value, types,
};
use cranelift_frontend::FunctionBuilder;

/// Computes Granlund?밠ontgomery `(magic, shift, add_lhs)` for exact signed 64-bit
/// division by any positive constant `d >= 2` (Hacker's Delight 짠10-3).
#[cfg(test)]
pub(crate) fn signed_magic_i64(d: i64) -> (i64, u32, bool) {
    debug_assert!(d >= 2);
    let ad = d as u128;
    let two63: u128 = 1u128 << 63;
    let anc = two63 - 1 - (two63 % ad);
    let mut p: u32 = 63;
    let mut q1 = two63 / anc;
    let mut r1 = two63 % anc;
    let mut q2 = two63 / ad;
    let mut r2 = two63 % ad;
    loop {
        p += 1;
        q1 <<= 1;
        r1 <<= 1;
        if r1 >= anc {
            q1 += 1;
            r1 -= anc;
        }
        q2 <<= 1;
        r2 <<= 1;
        if r2 >= ad {
            q2 += 1;
            r2 -= ad;
        }
        let delta = ad - r2;
        if !(q1 < delta || (q1 == delta && r1 == 0)) {
            break;
        }
    }
    let m = q2 + 1;
    let shift = p - 64;
    let add_lhs = m >= two63;
    (m as i64, shift, add_lhs)
}

/// `v` as the 64-bit word lists, tagged boxes and runtime helpers store: an `f64` as its bit
/// pattern and an `f32` as its zero-extended bit pattern, as in the tree translator.
pub(crate) fn float_to_word(builder: &mut FunctionBuilder<'_>, v: Value) -> Value {
    match builder.func.dfg.value_type(v) {
        types::F64 => builder.ins().bitcast(types::I64, MemFlags::new(), v),
        types::F32 => {
            let bits = builder.ins().bitcast(types::I32, MemFlags::new(), v);
            builder.ins().uextend(types::I64, bits)
        }
        _ => v,
    }
}

/// The value of type `ty` stored in the 64-bit word `bits` (see [`float_to_word`]).
pub(crate) fn word_to_value(builder: &mut FunctionBuilder<'_>, bits: Value, ty: &Ty) -> Value {
    match ty {
        Ty::F64 => builder.ins().bitcast(types::F64, MemFlags::new(), bits),
        Ty::F32 => {
            let low = builder.ins().ireduce(types::I32, bits);
            builder.ins().bitcast(types::F32, MemFlags::new(), low)
        }
        _ => sign_extend_narrow(builder, bits, ty),
    }
}

pub(crate) fn clif_val_ty(ty: &Ty) -> Type {
    match ty {
        Ty::F32 => types::F32,
        Ty::F64 => types::F64,
        Ty::Named { name, .. } if name == "std.arena.Id" => types::I128,
        Ty::Optional(inner) if matches!(inner.as_ref(), Ty::Named { name, .. } if name == "std.arena.Id") => {
            types::I128
        }
        _ => types::I64,
    }
}

fn clif_mem_ty(ty: &Ty) -> Type {
    match ty {
        Ty::Bool | Ty::I8 | Ty::U8 => types::I8,
        Ty::I16 | Ty::U16 => types::I16,
        Ty::I32 | Ty::U32 => types::I32,
        _ => clif_val_ty(ty),
    }
}

pub(crate) fn load_layout_value(
    builder: &mut FunctionBuilder<'_>,
    ptr: Value,
    offset: i32,
    ty: &Ty,
) -> Value {
    if *ty == Ty::Unit {
        return zero_value(builder, clif_val_ty(ty));
    }
    let mem_ty = clif_mem_ty(ty);
    let value = builder.ins().load(mem_ty, MemFlags::new(), ptr, offset);
    if mem_ty == clif_val_ty(ty) {
        value
    } else if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32) {
        builder.ins().sextend(clif_val_ty(ty), value)
    } else {
        builder.ins().uextend(clif_val_ty(ty), value)
    }
}

pub(crate) fn store_layout_value(
    builder: &mut FunctionBuilder<'_>,
    value: Value,
    ptr: Value,
    offset: i32,
    ty: &Ty,
) {
    if *ty == Ty::Unit {
        return;
    }
    let mem_ty = clif_mem_ty(ty);
    // A float literal is an `f64`; an `f32` field holds it rounded, as `f32(...)` would.
    let value = match (builder.func.dfg.value_type(value), mem_ty) {
        (types::F64, types::F32) => builder.ins().fdemote(types::F32, value),
        (types::F32, types::F64) => builder.ins().fpromote(types::F64, value),
        (from, to) if from.is_int() && to.is_int() && from.bits() > to.bits() => {
            builder.ins().ireduce(to, value)
        }
        // A literal `none` is one zero word; an `Id<T>?` slot holds two.
        (types::I64, types::I128) => builder.ins().uextend(types::I128, value),
        _ => value,
    };
    builder.ins().store(MemFlags::new(), value, ptr, offset);
}

/// Bytes per element of a `[ty]` list buffer. Scalars narrower than a word are packed at their
/// C size (`[u8]` 1, `[i32]`/`[f32]` 4), so a list can be handed to C without copying (Week 91).
pub(crate) fn list_element_stride(ty: &Ty, structs: &[HirStruct]) -> usize {
    avocet_hir::ValueLayouts::new(structs)
        .element_stride(ty)
        .unwrap_or(8)
        .max(1)
}

/// The sign-extended value of a narrow signed integer whose low bits `bits` holds; other
/// types are returned unchanged. Packed list elements are read zero-extended.
pub(crate) fn sign_extend_narrow(builder: &mut FunctionBuilder<'_>, bits: Value, ty: &Ty) -> Value {
    let narrow = match ty {
        Ty::I8 => types::I8,
        Ty::I16 => types::I16,
        Ty::I32 => types::I32,
        _ => return bits,
    };
    if builder.func.dfg.value_type(bits) != types::I64 {
        return bits;
    }
    let low = builder.ins().ireduce(narrow, bits);
    builder.ins().sextend(types::I64, low)
}

/// `data + idx * stride` for a power-of-two element stride.
pub(crate) fn list_elem_addr(
    builder: &mut FunctionBuilder<'_>,
    data: Value,
    idx: Value,
    stride: usize,
) -> Value {
    let offset = if stride.is_power_of_two() {
        builder
            .ins()
            .ishl_imm(idx, i64::from(stride.trailing_zeros()))
    } else {
        builder.ins().imul_imm(idx, stride as i64)
    };
    builder.ins().iadd(data, offset)
}

/// Loads a list element word of `stride` bytes, zero-extended to 64 bits.
pub(crate) fn load_elem_word(
    builder: &mut FunctionBuilder<'_>,
    addr: Value,
    stride: usize,
) -> Value {
    let flags = MemFlags::new();
    match stride {
        1 => builder.ins().uload8(types::I64, flags, addr, 0),
        2 => builder.ins().uload16(types::I64, flags, addr, 0),
        4 => builder.ins().uload32(flags, addr, 0),
        _ => builder.ins().load(types::I64, flags, addr, 0),
    }
}

/// Stores the low `stride` bytes of a list element word.
pub(crate) fn store_elem_word(
    builder: &mut FunctionBuilder<'_>,
    word: Value,
    addr: Value,
    stride: usize,
) {
    let flags = MemFlags::new();
    match stride {
        1 => builder.ins().istore8(flags, word, addr, 0),
        2 => builder.ins().istore16(flags, word, addr, 0),
        4 => builder.ins().istore32(flags, word, addr, 0),
        _ => builder.ins().store(flags, word, addr, 0),
    };
}

/// `1` when two values of a type with primitive equality (`avocet_hir::has_primitive_equality`)
/// are equal: strings by content, floats numerically, `Unit` always, and integers, `bool`,
/// `std.arena.Id`, `Duration`, `Instant` and `ffi.Ptr` by their native value.
pub(crate) fn emit_primitive_eq(
    builder: &mut FunctionBuilder<'_>,
    str_eq: FuncRef,
    lhs: Value,
    rhs: Value,
    ty: &Ty,
) -> Value {
    match ty {
        Ty::Unit => builder.ins().iconst(types::I64, 1),
        Ty::Str => {
            let call = builder.ins().call(str_eq, &[lhs, rhs]);
            builder.inst_results(call)[0]
        }
        t if t.is_float() => {
            let equal = builder.ins().fcmp(FloatCC::Equal, lhs, rhs);
            builder.ins().uextend(types::I64, equal)
        }
        _ => {
            let equal = builder.ins().icmp(IntCC::Equal, lhs, rhs);
            builder.ins().uextend(types::I64, equal)
        }
    }
}

/// Runtime handles for borrowed Map iteration and lookup (RFC-0019 Map equality).
#[derive(Clone, Copy)]
pub(crate) struct MapEqRefs {
    pub map_len: FuncRef,
    pub iter_begin: FuncRef,
    pub iter_next: FuncRef,
    pub iter_end: FuncRef,
    pub lookup: FuncRef,
}

/// Map equality (DESIGN-FE-003): equal lengths, then every left entry's key is looked up in
/// the right Map without cloning and the two borrowed values are compared by `value_eq`,
/// which receives the loaded values and returns `1` when they are equal. Value comparison is
/// the generated MIR equality function or a primitive comparison; only iteration and lookup
/// are Map-specific.
pub(crate) fn emit_map_eq(
    builder: &mut FunctionBuilder<'_>,
    refs: MapEqRefs,
    lhs: Value,
    rhs: Value,
    value_ty: &Ty,
    value_eq: &mut dyn FnMut(&mut FunctionBuilder<'_>, Value, Value) -> Result<Value, String>,
) -> Result<Value, String> {
    let MapEqRefs {
        map_len,
        iter_begin,
        iter_next,
        iter_end,
        lookup,
    } = refs;
    let left_len_call = builder.ins().call(map_len, &[lhs]);
    let right_len_call = builder.ins().call(map_len, &[rhs]);
    let left_len = builder.inst_results(left_len_call)[0];
    let right_len = builder.inst_results(right_len_call)[0];
    let same_len = builder.ins().icmp(IntCC::Equal, left_len, right_len);
    let zero = builder.ins().iconst(types::I64, 0);
    let begin = builder.create_block();
    let len_mismatch = builder.create_block();
    let head = builder.create_block();
    let body = builder.create_block();
    let done = builder.create_block();
    let value_mismatch = builder.create_block();
    let lookup_mismatch = builder.create_block();
    let merge = builder.create_block();
    builder.append_block_param(merge, types::I64);
    builder.ins().brif(same_len, begin, &[], len_mismatch, &[]);

    builder.switch_to_block(begin);
    let iter_slot = builder.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        avocet_rt::AVOCET_MAP_ITER_STATE_BYTES as u32,
        3,
    ));
    let key_word_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let key_bytes_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let key_len_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let left_value_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let right_value_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let found_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 1, 0));
    let ptr_ty = builder.func.dfg.value_type(lhs);
    let iter_ptr = builder.ins().stack_addr(ptr_ty, iter_slot, 0);
    let key_word_ptr = builder.ins().stack_addr(ptr_ty, key_word_slot, 0);
    let key_bytes_ptr = builder.ins().stack_addr(ptr_ty, key_bytes_slot, 0);
    let key_len_ptr = builder.ins().stack_addr(ptr_ty, key_len_slot, 0);
    let left_value_ptr = builder.ins().stack_addr(ptr_ty, left_value_slot, 0);
    let right_value_ptr = builder.ins().stack_addr(ptr_ty, right_value_slot, 0);
    let found_ptr = builder.ins().stack_addr(ptr_ty, found_slot, 0);
    let _ = builder.ins().call(iter_begin, &[lhs, iter_ptr]);
    builder.ins().jump(head, &[]);

    builder.switch_to_block(head);
    let zero_word = builder.ins().iconst(types::I64, 0);
    let zero_byte = builder.ins().iconst(types::I8, 0);
    builder
        .ins()
        .store(MemFlags::new(), zero_word, key_word_ptr, 0);
    builder
        .ins()
        .store(MemFlags::new(), zero_word, key_bytes_ptr, 0);
    builder
        .ins()
        .store(MemFlags::new(), zero_word, key_len_ptr, 0);
    builder
        .ins()
        .store(MemFlags::new(), zero_word, left_value_ptr, 0);
    builder
        .ins()
        .store(MemFlags::new(), zero_byte, found_ptr, 0);
    let next_status = builder.ins().call(
        iter_next,
        &[
            iter_ptr,
            key_word_ptr,
            key_bytes_ptr,
            key_len_ptr,
            left_value_ptr,
            found_ptr,
        ],
    );
    let _ = builder.inst_results(next_status)[0];
    let found = builder.ins().load(types::I8, MemFlags::new(), found_ptr, 0);
    let has_entry = builder.ins().icmp_imm(IntCC::NotEqual, found, 0);
    builder.ins().brif(has_entry, body, &[], done, &[]);

    builder.switch_to_block(body);
    let key_word = builder
        .ins()
        .load(types::I64, MemFlags::new(), key_word_ptr, 0);
    let key_bytes = builder
        .ins()
        .load(types::I64, MemFlags::new(), key_bytes_ptr, 0);
    let key_len = builder
        .ins()
        .load(types::I64, MemFlags::new(), key_len_ptr, 0);
    let lookup_status = builder.ins().call(
        lookup,
        &[
            rhs,
            key_word,
            key_bytes,
            key_len,
            right_value_ptr,
            found_ptr,
        ],
    );
    let _ = builder.inst_results(lookup_status)[0];
    let found = builder.ins().load(types::I8, MemFlags::new(), found_ptr, 0);
    let found_key = builder.ins().icmp_imm(IntCC::NotEqual, found, 0);
    let compare = builder.create_block();
    builder
        .ins()
        .brif(found_key, compare, &[], lookup_mismatch, &[]);

    builder.switch_to_block(compare);
    let left_value = builder
        .ins()
        .load(ptr_ty, MemFlags::new(), left_value_ptr, 0);
    let right_value = builder
        .ins()
        .load(ptr_ty, MemFlags::new(), right_value_ptr, 0);
    let left = load_layout_value(builder, left_value, 0, value_ty);
    let right = load_layout_value(builder, right_value, 0, value_ty);
    let equal = value_eq(builder, left, right)?;
    let equal = builder.ins().icmp_imm(IntCC::NotEqual, equal, 0);
    builder.ins().brif(equal, head, &[], value_mismatch, &[]);

    builder.switch_to_block(done);
    let _ = builder.ins().call(iter_end, &[iter_ptr]);
    let one = builder.ins().iconst(types::I64, 1);
    builder.ins().jump(merge, &[one]);

    builder.switch_to_block(value_mismatch);
    let _ = builder.ins().call(iter_end, &[iter_ptr]);
    builder.ins().jump(merge, &[zero]);

    builder.switch_to_block(lookup_mismatch);
    let _ = builder.ins().call(iter_end, &[iter_ptr]);
    builder.ins().jump(merge, &[zero]);

    builder.switch_to_block(len_mismatch);
    builder.ins().jump(merge, &[zero]);

    for block in [
        begin,
        head,
        body,
        compare,
        done,
        value_mismatch,
        lookup_mismatch,
        len_mismatch,
    ] {
        builder.seal_block(block);
    }
    builder.switch_to_block(merge);
    builder.seal_block(merge);
    Ok(builder.block_params(merge)[0])
}

/// A trivial scalar as the unsigned integer of its width in an `i64`, as the word entry points
/// of the pool take it (`avocet_arena_set_word_v1`).
pub(crate) fn word_bits(builder: &mut FunctionBuilder<'_>, value: Value) -> Value {
    let ty = builder.func.dfg.value_type(value);
    let int = if ty.is_float() {
        let int_ty = Type::int(ty.bits() as u16).expect("float width");
        builder.ins().bitcast(int_ty, MemFlags::new(), value)
    } else {
        value
    };
    if builder.func.dfg.value_type(int) == types::I64 {
        int
    } else {
        builder.ins().uextend(types::I64, int)
    }
}

pub(crate) fn zero_value(builder: &mut FunctionBuilder<'_>, ty: Type) -> Value {
    match ty {
        types::F64 => builder.ins().f64const(0.0),
        types::F32 => builder.ins().f32const(0.0),
        types::I128 => {
            let zero = builder.ins().iconst(types::I64, 0);
            builder.ins().uextend(types::I128, zero)
        }
        _ => builder.ins().iconst(ty, 0),
    }
}
