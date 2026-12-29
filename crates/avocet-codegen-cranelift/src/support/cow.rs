//! MVS copy-on-write (`make_unique`) for the native CFG translator.
//!
//! A record, tuple, list or pool that two bindings share is copied before an in-place update
//! writes into it, so the update reaches only the binding it names (see
//! `avocet_mir::uniqueness`). An object is unique when its header word is `0`: a thread-local
//! object with no other reference, not pinned for foreign code. Anything else (another
//! reference, a shared-atomic or pinned object, a constant or a stack object of another frame)
//! takes the copy.

use avocet_hir::Ty;
use avocet_mir::{MirOperand, MirPlace};
use cranelift_codegen::ir::{
    Block, FuncRef, InstBuilder, MemFlags, StackSlotData, StackSlotKind, Value, types,
};
use cranelift_frontend::FunctionBuilder;

use crate::checked_ops::emit_trap_return;
use crate::meta::ProgramMeta;
use crate::runtime_abi::LocalRtRefs;
use crate::support::ownership as jit_ownership;
use crate::value_ops::{load_layout_value, store_layout_value};

/// The runtime copies of the `std.collections` and `std.arena` layouts.
#[derive(Clone, Copy)]
pub(crate) struct CowRefs {
    map_copy: FuncRef,
    pub(crate) list_copy: FuncRef,
    arena_copy: FuncRef,
}

impl CowRefs {
    pub(crate) fn from_core(mut core: impl FnMut(&str) -> Option<FuncRef>) -> Result<Self, String> {
        let mut get = |symbol: &str| {
            core(symbol).ok_or_else(|| format!("runtime symbol '{symbol}' is not in CORE_FNS"))
        };
        Ok(Self {
            map_copy: get("avocet_map_copy_v1")?,
            list_copy: get("avocet_list_copy")?,
            arena_copy: get("avocet_arena_copy_v1")?,
        })
    }
}

/// The objects an update of `place` writes into, root first, ending with `place` itself:
/// `o.inner.items` gives `o`, `o.inner` and `o.inner.items`.
pub(crate) fn place_path(place: &MirPlace) -> Vec<&MirPlace> {
    let mut out = vec![place];
    let mut cur = place;
    while let MirPlace::Field { base, .. } | MirPlace::Index { base, .. } = cur {
        out.push(base.as_ref());
        cur = base;
    }
    out.reverse();
    out
}

/// The receiver a builtin method call updates in place: a list for `push`, `insert`, `remove`,
/// and `clear`, a pool for `insert`, `set`, `remove` and `clear`. `None` for other calls.
pub(crate) fn updated_receiver<'a>(
    callee: &str,
    receiver_ty: impl FnOnce(&MirPlace) -> Option<Ty>,
    args: &'a [avocet_mir::MirCfgArg],
) -> Option<&'a MirPlace> {
    let method = callee.strip_prefix('.')?;
    let MirOperand::Place(place) = &args.first()?.operand else {
        return None;
    };
    let ty = receiver_ty(place)?;
    let updates = match method {
        "push" | "__pop" | "__remove" => matches!(ty, Ty::List(_)),
        "insert" => matches!(ty, Ty::List(_)) || jit_ownership::pool_elem(&ty).is_some(),
        "clear" => matches!(ty, Ty::List(_)) || jit_ownership::pool_elem(&ty).is_some(),
        "set" => jit_ownership::pool_elem(&ty).is_some(),
        "remove" => {
            matches!(ty, Ty::Map { .. } | Ty::List(_)) || jit_ownership::pool_elem(&ty).is_some()
        }
        _ => false,
    };
    updates.then_some(place)
}

/// Whether copy-on-write can copy a value of type `ty`.
pub(crate) fn copyable(meta: &ProgramMeta<'_>, ty: &Ty) -> bool {
    matches!(ty, Ty::List(_) | Ty::Tuple(_) | Ty::Map { .. })
        || jit_ownership::pool_elem(ty).is_some()
        || meta.struct_def(ty).is_some()
}

/// Branches on whether the object `value` points to is shared. Returns `(shared, done)`: the
/// builder is left in `shared`, which must end with a jump to `done`; a unique (or null) object
/// goes to `done` directly.
pub(crate) fn branch_if_shared(builder: &mut FunctionBuilder<'_>, value: Value) -> (Block, Block) {
    let check = builder.create_block();
    let shared = builder.create_block();
    let done = builder.create_block();
    builder.set_cold_block(shared);
    builder.ins().brif(value, check, &[], done, &[]);
    builder.switch_to_block(check);
    let header = builder.ins().load(types::I64, MemFlags::new(), value, -8);
    builder.ins().brif(header, shared, &[], done, &[]);
    builder.switch_to_block(shared);
    (shared, done)
}

/// Emits a copy of the object `old` of type `ty` that holds a reference of its own to each heap
/// child, releases `old` with `release_old`, and returns the copy, which the caller stores where
/// `old` was. A failed descriptor copy raises an invariant trap and returns from the function
/// (`ret_ty`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn copy_value(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    cow: &CowRefs,
    meta: &ProgramMeta<'_>,
    old: Value,
    ty: &Ty,
    ret_ty: types::Type,
    release_old: impl FnOnce(&mut FunctionBuilder<'_>),
) -> Result<Value, String> {
    // Maps and pools copy their storage through the descriptor they were created with.
    let descriptor_copy = match ty {
        Ty::Map { .. } => Some(cow.map_copy),
        _ if jit_ownership::pool_elem(ty).is_some() => Some(cow.arena_copy),
        _ => None,
    };
    if let Some(copy) = descriptor_copy {
        let slot =
            builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        let out = builder.ins().stack_addr(types::I64, slot, 0);
        let call = builder.ins().call(copy, &[old, out]);
        let status = builder.inst_results(call)[0];
        let ok = builder
            .ins()
            .icmp_imm(cranelift_codegen::ir::condcodes::IntCC::Equal, status, 0);
        let success = builder.create_block();
        let failure = builder.create_block();
        // Both follow the copy, which only a shared object takes.
        builder.set_cold_block(success);
        builder.set_cold_block(failure);
        builder.ins().brif(ok, success, &[], failure, &[]);
        // The failure path does not rejoin: a join here would make every value live across the
        // copy a parameter of the block after each uniqueness check, also on the unique path.
        builder.switch_to_block(failure);
        emit_trap_return(
            builder,
            rt.trap,
            ret_ty,
            avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
        );
        builder.switch_to_block(success);
        // Load the copy after `old` is released, so the two are never live together and the
        // block after the uniqueness check can keep the object where `old` was.
        release_old(builder);
        return Ok(builder.ins().stack_load(types::I64, slot, 0));
    }
    if let Ty::List(elem) = ty {
        let call = builder.ins().call(cow.list_copy, &[old]);
        let copy = builder.inst_results(call)[0];
        if avocet_mir::needs_rc(elem) {
            builder.ins().call(rt.list_dup_elems, &[copy]);
        }
        release_old(builder);
        return Ok(copy);
    }
    let words: Vec<Ty> = match ty {
        Ty::Tuple(elems) => elems.clone(),
        _ => {
            let def = meta
                .struct_def(ty)
                .ok_or_else(|| format!("copy-on-write of unsupported type '{ty}'"))?;
            let args = match ty {
                Ty::Named { args, .. } => args.as_slice(),
                _ => &[],
            };
            def.fields
                .iter()
                .map(|f| generic_arg(&f.ty, &def.generic_params, args))
                .collect()
        }
    };
    let size = meta.record_size(ty)?;
    // Record and tuple boxes are allocated and released 8-aligned, whatever their fields'
    // alignment (`struct Flags { a: bool }` has 1): the copy is released like the original.
    let size = builder.ins().iconst(types::I64, size as i64);
    let align = builder.ins().iconst(types::I64, 8);
    let call = builder.ins().call(rt.alloc, &[size, align]);
    let copy = builder.inst_results(call)[0];
    for (i, word_ty) in words.iter().enumerate() {
        let offset = meta.record_offset(ty, i)?;
        let word = load_layout_value(builder, old, offset, word_ty);
        store_layout_value(builder, word, copy, offset, word_ty);
        if avocet_mir::needs_rc(word_ty) {
            builder.ins().call(rt.dup, &[word]);
        }
    }
    release_old(builder);
    Ok(copy)
}

/// A field type with a record's generic parameter replaced by its type argument. A parameter
/// without an argument counts as a heap value, so its copy takes a reference (`avocet_dup`
/// ignores null and constants).
fn generic_arg(ty: &Ty, generics: &[String], args: &[Ty]) -> Ty {
    match ty {
        Ty::Named { name, args: inner } if inner.is_empty() => generics
            .iter()
            .position(|g| g == name)
            .map_or_else(|| ty.clone(), |i| args.get(i).cloned().unwrap_or(Ty::Str)),
        _ => ty.clone(),
    }
}
