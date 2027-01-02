//! Domain-structured call emission for native CFG lowering.
//!
//! [`emit_call`] dispatches in a fixed 10-step priority order so overlapping callee names
//! (such as `.release`/`.len` on FFI views vs. normal methods, or `task.__spawn`/`timeout` vs.
//! `task.__scope`) always resolve identically across JIT and AOT backends.
//!
//! Every matched handler returns `Ok(CallDispatch::Handled(value))` — including void/`Unit`
//! operations, which explicitly yield `builder.ins().iconst(types::I64, 0)` — while non-matching
//! handlers return `Ok(CallDispatch::Unhandled)` to fall through to the next step.

use avocet_diag::ByteSpan;
use avocet_hir::Ty;
use avocet_parser::BinaryOp;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    FuncRef, InstBuilder, StackSlotData, StackSlotKind, Type, Value, types,
};
use cranelift_frontend::FunctionBuilder;

use crate::checked_ops::{
    INVARIANT_TRAP, emit_checked_integer_binop, emit_pool_handle_check, emit_pool_status_check,
    emit_trap_return,
};
use crate::map_ops::{
    MapReadMode, create_map_value_staging_slot, emit_map_make_some, emit_map_read,
    emit_verify_map_slot_canary,
};
use crate::runtime::TrapTable;
use crate::strings::LocalStringSource;
use crate::support::{
    ffi as jit_ffi, json as jit_json, ownership as jit_ownership, py as jit_py, sys as jit_sys,
    task as jit_task, values as jit_values,
};
use crate::value_ops::{
    clif_val_ty, float_to_word, list_element_stride, load_layout_value, store_layout_value,
    word_bits, zero_value,
};

use super::places;
use super::state::{BodyConfig, BodyRefs};

/// Explicit outcome for domain call handlers.
///
/// Using a dedicated enum instead of `Option<Value>` prevents confusing an unhandled callee with
/// a void/`Unit` call (which always returns `CallDispatch::Handled(iconst(I64, 0))`).
enum CallDispatch {
    Handled(Value),
    Unhandled,
}

/// Emits a call in a native CFG body following the fixed 10-step dispatch order.
///
/// Callees borrow or consume heap arguments and return an owned result. Perceus has already
/// inserted the `dup`/`drop` instructions for each argument's mode. In the JIT a callee reports
/// a contract violation through the trap state; unwind like the tree translator does, leaving
/// teardown to reclaim the live values.
#[allow(clippy::too_many_arguments)]
pub(super) fn emit_call(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    traps: &mut TrapTable,
    strings: &mut LocalStringSource<'_>,
    callee: &str,
    args: &[(Value, Ty)],
    result_ty: &Ty,
    span: ByteSpan,
) -> Result<Value, String> {
    // 1. C FFI calls, `ffi.*` builtins, `FFI_VIEW` (`.to_owned`/`.len`), and FFI `.release`.
    if let CallDispatch::Handled(v) =
        try_emit_ffi_call(builder, config, refs, traps, callee, args, span)?
    {
        return Ok(v);
    }
    // 2. Python interop (`py.*` module calls, receiver methods, buffers, DLPack).
    if let CallDispatch::Handled(v) =
        try_emit_py_call(builder, config, refs, strings, callee, args, result_ty)?
    {
        return Ok(v);
    }
    // 3. Closure construction (`value.__closure$*`) and indirect invocation (`value.__invoke`).
    if let CallDispatch::Handled(v) = try_emit_closure_call(builder, config, refs, callee, args)? {
        return Ok(v);
    }
    // 4. Map iteration helpers (`$map_for_*`) and checked map lookup (`value.__map_get`).
    if let CallDispatch::Handled(v) =
        try_emit_map_builtin_call(builder, config, refs, traps, callee, args, span)?
    {
        return Ok(v);
    }
    // 5. Structured concurrency (`task.__spawn`/`timeout`/`cancel`/`await`/`is_cancelled`).
    if let CallDispatch::Handled(v) =
        try_emit_task_call(builder, config, refs, traps, callee, args, result_ty, span)?
    {
        return Ok(v);
    }
    // 6. Native print builtins (`$print` / `$println`).
    if let CallDispatch::Handled(v) = try_emit_print_call(builder, refs, callee, args)? {
        return Ok(v);
    }
    // 7. Typed JSON runtime serialization/deserialization (`jit_json::runtime_symbol`).
    if let CallDispatch::Handled(v) =
        try_emit_json_call(builder, config, refs, strings, callee, args)?
    {
        return Ok(v);
    }
    // 8. System/time/path calls (`native_sys_call`).
    if let CallDispatch::Handled(v) = try_emit_sys_call(builder, refs, callee, args)? {
        return Ok(v);
    }
    // 9. Dot-prefixed native methods (`.method` on Sys, Duration, Pool, Map, List, Str, Core).
    if let CallDispatch::Handled(v) =
        try_emit_dot_method(builder, config, refs, traps, callee, args, result_ty, span)?
    {
        return Ok(v);
    }
    // 10. Direct user/module calls and `task.__scope$*` scoped calls.
    emit_direct_callee_call(builder, config, refs, traps, callee, args, span)
}

/// Step 1: C FFI calls (`c_refs`), `ffi.*` builtins, and `FFI_VIEW`/`FFI_CALLBACK`/`FFI_PIN_GUARD`
/// methods that take precedence over generic `.method` dispatch.
#[allow(clippy::too_many_arguments)]
fn try_emit_ffi_call(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    traps: &mut TrapTable,
    callee: &str,
    args: &[(Value, Ty)],
    span: ByteSpan,
) -> Result<CallDispatch, String> {
    let BodyConfig {
        meta,
        ptr_ty,
        ret_clif_ty,
        is_aot,
        ..
    } = *config;
    let (rt, core_refs, c_refs) = (&refs.rt, &refs.core_refs, &refs.c_refs);

    // FFI-7/FFI-8: C calls with callbacks and the callback built-ins.
    let ffi_call = if let Some(foreign) = c_refs.get(callee) {
        let value = jit_ffi::emit_native_c_call(
            builder,
            (meta, ptr_ty, rt.alloc),
            foreign,
            args,
            (rt.pin_enter, rt.pin_exit),
        )?;
        Some((value, !foreign.1.callbacks.is_empty()))
    } else {
        match callee {
            "ffi.callback" => {
                let id = traps.register_callback_released(span);
                let operand = if is_aot {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                };
                let operand = builder.ins().iconst(types::I64, operand);
                let call = builder
                    .ins()
                    .call(core_refs["avocet_callback_new"], &[args[0].0, operand]);
                Some((builder.inst_results(call)[0], false))
            }
            "ffi.c_str_view" => Some((args[0].0, false)),
            "ffi.is_null" => {
                let null = builder.ins().icmp_imm(IntCC::Equal, args[0].0, 0);
                Some((builder.ins().uextend(types::I64, null), false))
            }
            "ffi.pin" => {
                if avocet_mir::needs_rc(&args[0].1) {
                    builder.ins().call(rt.pin_enter, &[args[0].0]);
                }
                Some((args[0].0, false))
            }
            ".to_owned" | ".len"
                if args
                    .first()
                    .is_some_and(|(_, ty)| ty.named_type_name() == Some(avocet_ffi::FFI_VIEW)) =>
            {
                let f = if callee == ".len" {
                    rt.c_strlen
                } else {
                    rt.str_from_c
                };
                let call = builder.ins().call(f, &[args[0].0]);
                Some((builder.inst_results(call)[0], false))
            }
            "ffi.poll_callbacks" => {
                let call = builder.ins().call(core_refs["avocet_callback_poll"], &[]);
                Some((builder.inst_results(call)[0], true))
            }
            ".release"
                if args.first().is_some_and(|(_, ty)| {
                    ty.named_type_name() == Some(avocet_ffi::FFI_CALLBACK)
                }) =>
            {
                builder
                    .ins()
                    .call(core_refs["avocet_callback_release"], &[args[0].0]);
                // Void/`Unit` call returns 0 explicitly.
                Some((builder.ins().iconst(types::I64, 0), true))
            }
            ".release"
                if args.first().is_some_and(|(_, ty)| {
                    ty.named_type_name() == Some(avocet_ffi::FFI_PIN_GUARD)
                }) =>
            {
                if let Ty::Named {
                    args: type_args, ..
                } = &args[0].1
                    && type_args.first().is_some_and(avocet_mir::needs_rc)
                {
                    builder.ins().call(rt.pin_exit, &[args[0].0]);
                }
                // Void/`Unit` call returns 0 explicitly.
                Some((builder.ins().iconst(types::I64, 0), false))
            }
            _ => None,
        }
    };
    let Some((value, may_trap)) = ffi_call else {
        return Ok(CallDispatch::Unhandled);
    };
    if may_trap && !is_aot {
        let trapped = builder.ins().call(rt.has_trap, &[]);
        let trapped = builder.inst_results(trapped)[0];
        let abort = builder.create_block();
        builder.set_cold_block(abort);
        let resume = builder.create_block();
        builder.ins().brif(trapped, abort, &[], resume, &[]);
        builder.switch_to_block(abort);
        let zero = zero_value(builder, ret_clif_ty);
        builder.ins().return_(&[zero]);
        builder.switch_to_block(resume);
    }
    Ok(CallDispatch::Handled(value))
}

/// Step 2: Python module calls, receiver methods, availability queries, buffers, and DLPack.
#[allow(clippy::too_many_arguments)]
fn try_emit_py_call(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    strings: &mut LocalStringSource<'_>,
    callee: &str,
    args: &[(Value, Ty)],
    result_ty: &Ty,
) -> Result<CallDispatch, String> {
    let ptr_ty = config.ptr_ty;
    let rt = &refs.rt;

    if let Some((module, path, ret_kind_override)) = jit_py::module_call_with_ret_kind(callee) {
        let attr = path.strip_prefix('.');
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            (args.len().max(1) * 8) as u32,
            3,
        ));
        for (index, (value, ty)) in args.iter().enumerate() {
            let kind = builder.ins().iconst(types::I64, jit_py::py_kind(ty));
            let value = float_to_word(builder, *value);
            let arg = builder.ins().call(rt.py_arg, &[value, kind]);
            let arg = builder.inst_results(arg)[0];
            builder.ins().stack_store(arg, slot, (index * 8) as i32);
        }
        let args_ptr = builder.ins().stack_addr(ptr_ty, slot, 0);
        let module = strings.emit_static_string(builder, ptr_ty, module)?;
        let path = strings.emit_static_string(builder, ptr_ty, attr.unwrap_or(path))?;
        let len = builder.ins().iconst(
            types::I64,
            if attr.is_some() {
                -1
            } else {
                args.len() as i64
            },
        );
        let ret_kind =
            ret_kind_override.unwrap_or_else(|| jit_py::py_kind(jit_py::result_ok(result_ty)));
        let kind = builder.ins().iconst(types::I64, ret_kind);
        let call = builder
            .ins()
            .call(rt.py_call, &[module, path, args_ptr, len, kind]);
        return Ok(CallDispatch::Handled(builder.inst_results(call)[0]));
    }
    if let Some((receiver, ty)) = args.first()
        && let Some((symbol, kind)) = jit_py::method(ty, callee)
    {
        let func = match symbol {
            "avocet_py_err_type" => rt.py_err_type,
            "avocet_py_err_message" => rt.py_err_message,
            "avocet_py_getattr" => rt.py_getattr,
            "avocet_py_len" => rt.py_len,
            _ => rt.py_convert,
        };
        let mut values = vec![*receiver];
        if let Some(kind) = kind {
            values.push(builder.ins().iconst(types::I64, kind));
        } else {
            values.extend(args.iter().skip(1).map(|(v, _)| *v));
        }
        let call = builder.ins().call(func, &values);
        return Ok(CallDispatch::Handled(builder.inst_results(call)[0]));
    }
    if matches!(callee, "py.available" | "py.free_threaded" | "py.version") {
        let func = match callee {
            "py.available" => rt.py_available,
            "py.free_threaded" => rt.py_free_threaded,
            _ => rt.py_version,
        };
        let call = builder.ins().call(func, &[]);
        let result = builder.inst_results(call)[0];
        return Ok(CallDispatch::Handled(if callee == "py.version" {
            result
        } else {
            builder.ins().uextend(types::I64, result)
        }));
    }
    if matches!(callee, "py.as_buffer" | "py.as_writable_buffer") {
        let [(arg, _), (kind, _)] = args else {
            return Err("invalid Python buffer arguments".into());
        };
        let func = if callee == "py.as_buffer" {
            rt.py_as_buffer
        } else {
            rt.py_as_writable_buffer
        };
        let call = builder.ins().call(func, &[*arg, *kind]);
        return Ok(CallDispatch::Handled(builder.inst_results(call)[0]));
    }
    if matches!(
        callee,
        "py.to_dlpack" | "py.from_dlpack" | "py.dlpack_to_list"
    ) {
        let [(arg, ty)] = args else {
            return Err("invalid Python buffer argument".into());
        };
        let func = match callee {
            "py.to_dlpack" => rt.py_to_dlpack,
            "py.from_dlpack" => rt.py_from_dlpack,
            _ => rt.py_dlpack_to_list,
        };
        let ty = if callee == "py.dlpack_to_list" {
            jit_py::result_ok(result_ty)
        } else {
            ty
        };
        let call = if callee == "py.from_dlpack" {
            builder.ins().call(func, &[*arg])
        } else {
            let kind = match ty {
                Ty::List(inner) => jit_py::py_kind(inner),
                _ => avocet_rt::PY_KIND_OBJECT,
            };
            let kind = builder.ins().iconst(types::I64, kind);
            builder.ins().call(func, &[*arg, kind])
        };
        return Ok(CallDispatch::Handled(builder.inst_results(call)[0]));
    }
    Ok(CallDispatch::Unhandled)
}

/// Step 3: Closure allocation (`value.__closure$*`) and indirect invocation (`value.__invoke`).
fn try_emit_closure_call(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    callee: &str,
    args: &[(Value, Ty)],
) -> Result<CallDispatch, String> {
    let BodyConfig {
        ptr_ty,
        ret_clif_ty,
        is_aot,
        ..
    } = *config;
    let (rt, core_refs, closure_refs) = (&refs.rt, &refs.core_refs, &refs.closure_refs);

    if let Some((adapter, env)) = closure_refs.get(callee) {
        let code = builder.ins().func_addr(ptr_ty, *adapter);
        let (env, values) = match env {
            Some((env, layout)) => {
                let slot = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    layout.size as u32,
                    3,
                ));
                let values = builder.ins().stack_addr(ptr_ty, slot, 0);
                for ((value, ty), offset) in args.iter().zip(&layout.field_offsets) {
                    if avocet_mir::needs_rc(ty) {
                        builder.ins().call(rt.dup, &[*value]);
                    }
                    store_layout_value(builder, *value, values, *offset as i32, ty);
                }
                (builder.ins().symbol_value(ptr_ty, *env), values)
            }
            None => {
                let null = builder.ins().iconst(ptr_ty, 0);
                (null, null)
            }
        };
        let call = builder
            .ins()
            .call(core_refs["avocet_closure_new_v1"], &[code, env, values]);
        return Ok(CallDispatch::Handled(builder.inst_results(call)[0]));
    }
    if callee == "value.__invoke" {
        let [(closure, Ty::Fn { params, ret }), rest @ ..] = args else {
            return Err("invalid closure invocation".into());
        };
        let call = {
            let entry = builder
                .ins()
                .call(core_refs["avocet_closure_entry"], &[*closure]);
            let address = builder.inst_results(entry)[0];
            let abi = cranelift_codegen::ir::Signature::new(builder.func.signature.call_conv);
            let sig = builder.import_signature(jit_values::signature(abi, params, ret));
            let mut values = vec![*closure];
            for ((value, _), ty) in rest.iter().zip(params) {
                values.push(jit_values::coerce_arg(builder, *value, ty));
            }
            builder.ins().call_indirect(sig, address, &values)
        };
        let result = builder.inst_results(call)[0];
        if !is_aot {
            let call = builder.ins().call(rt.has_trap, &[]);
            let trapped = builder.inst_results(call)[0];
            let abort = builder.create_block();
            let done = builder.create_block();
            builder.ins().brif(trapped, abort, &[], done, &[]);
            builder.switch_to_block(abort);
            let zero = zero_value(builder, ret_clif_ty);
            builder.ins().return_(&[zero]);
            builder.switch_to_block(done);
        }
        return Ok(CallDispatch::Handled(result));
    }
    Ok(CallDispatch::Unhandled)
}

/// Step 4: Map iteration helpers (`$map_for_*`) and checked map lookup (`value.__map_get`).
#[allow(clippy::too_many_arguments)]
fn try_emit_map_builtin_call(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    traps: &mut TrapTable,
    callee: &str,
    args: &[(Value, Ty)],
    span: ByteSpan,
) -> Result<CallDispatch, String> {
    match (callee, args) {
        ("$map_for_next", [_, (index, _), (len, _)]) => {
            let more = builder.ins().icmp(IntCC::SignedLessThan, *index, *len);
            return Ok(CallDispatch::Handled(
                builder.ins().uextend(types::I64, more),
            ));
        }
        // The index cannot exceed the snapshot length.
        ("$map_for_advance", [_, (index, _)]) => {
            return Ok(CallDispatch::Handled(builder.ins().iadd_imm(*index, 1)));
        }
        // Void/`Unit` call returns 0 explicitly.
        ("$map_for_end", [_, _]) => {
            return Ok(CallDispatch::Handled(builder.ins().iconst(types::I64, 0)));
        }
        _ => {}
    }
    if callee == "value.__map_get" {
        let [
            (
                map,
                Ty::Map {
                    value: stored_ty, ..
                },
            ),
            (key, _),
        ] = args
        else {
            return Err("invalid map lookup".into());
        };
        let missing_trap = if config.is_aot {
            avocet_rt::aot::AotTrapKind::MapKeyNotFound.with_id(0)
        } else {
            i64::from(traps.register_assertion(
                config.assert_owner.to_string(),
                span,
                Some("map key not found".into()),
            ))
        };
        let value = emit_map_read(
            builder,
            &refs.rt,
            &refs.core_refs,
            config.meta,
            *map,
            *key,
            stored_ty,
            MapReadMode::Index {
                missing_trap,
                ret_clif_ty: config.ret_clif_ty,
            },
            config.ptr_ty,
        )?;
        return Ok(CallDispatch::Handled(value));
    }
    Ok(CallDispatch::Unhandled)
}

/// Step 5: Task spawning, timeouts, cancellation, awaiting, and cancellation queries.
///
/// Note that `task.__scope$*` intentionally falls through to Step 10 (`emit_direct_callee_call`).
#[allow(clippy::too_many_arguments)]
fn try_emit_task_call(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    traps: &mut TrapTable,
    callee: &str,
    args: &[(Value, Ty)],
    result_ty: &Ty,
    span: ByteSpan,
) -> Result<CallDispatch, String> {
    let BodyConfig {
        meta,
        ptr_ty,
        ret_clif_ty,
        is_aot,
        assert_owner,
        ..
    } = *config;
    let (rt, core_refs, spawn_refs) = (&refs.rt, &refs.core_refs, &refs.spawn_refs);

    if let Some((kind @ ("spawn" | "timeout"), target)) = jit_task::closure_call(callee) {
        let (poll, cleanup) = spawn_refs[callee];
        let poll = builder.ins().func_addr(ptr_ty, poll);
        let cleanup = builder.ins().func_addr(ptr_ty, cleanup);
        let count = args.len() - 1;
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            (8 * count.max(1)) as u32,
            3,
        ));
        for (i, (value, ty)) in args.iter().skip(1).enumerate() {
            if avocet_mir::needs_rc(ty) {
                builder.ins().call(rt.dup, &[*value]);
            }
            builder.ins().stack_store(*value, slot, (8 * i) as i32);
        }
        let addr = builder.ins().stack_addr(ptr_ty, slot, 0);
        let count = builder.ins().iconst(types::I64, count as i64);
        let timeout_scope = (kind == "timeout").then(|| {
            let opened = builder
                .ins()
                .call(core_refs["avocet_task_scope_enter"], &[]);
            builder.inst_results(opened)[0]
        });
        let scope = timeout_scope.unwrap_or(args[0].0);
        let call = builder.ins().call(
            core_refs["avocet_task_spawn_words"],
            &[scope, poll, cleanup, addr, count],
        );
        let handle = builder.inst_results(call)[0];
        if timeout_scope.is_none() {
            return Ok(CallDispatch::Handled(handle));
        }
        let (_, target_ret) = &meta.cfg_callees[target];
        let variant = jit_task::timeout_variant(meta, target_ret)
            .ok_or("timeout requires str or an error enum with Timeout(str)")?;
        let output =
            builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
        let zero = builder.ins().iconst(types::I64, 0);
        builder.ins().stack_store(zero, output, 0);
        builder.ins().stack_store(zero, output, 8);
        let out = builder.ins().stack_addr(ptr_ty, output, 0);
        let waited = builder.ins().call(
            core_refs["avocet_task_timeout_words"],
            &[scope, handle, args[0].0, out],
        );
        let ready = builder.inst_results(waited)[0];
        let value = builder.ins().stack_load(types::I64, output, 0);
        if avocet_mir::needs_rc(target_ret) {
            builder.ins().call(rt.dup, &[value]);
        }
        let closed = builder
            .ins()
            .call(core_refs["avocet_task_scope_close"], &[scope]);
        let trap = builder.inst_results(closed)[0];
        builder
            .ins()
            .call(core_refs["avocet_task_restore_trap"], &[trap]);

        let completed = builder.create_block();
        let expired = builder.create_block();
        let done = builder.create_block();
        builder.append_block_param(done, types::I64);
        builder.ins().brif(ready, completed, &[], expired, &[]);
        builder.switch_to_block(completed);
        let value = if matches!(target_ret, Ty::Result { .. }) {
            value
        } else {
            let call = builder.ins().call(rt.tagged_new1, &[zero, value]);
            builder.inst_results(call)[0]
        };
        builder.ins().jump(done, &[value]);
        builder.switch_to_block(expired);
        let message = builder
            .ins()
            .call(core_refs["avocet_task_timeout_message"], &[]);
        let mut error = builder.inst_results(message)[0];
        if let Some(tag) = variant {
            let tag = builder.ins().iconst(types::I64, tag);
            let call = builder.ins().call(rt.tagged_new1, &[tag, error]);
            error = builder.inst_results(call)[0];
        }
        let tag = builder.ins().iconst(types::I64, 1);
        let call = builder.ins().call(rt.tagged_new1, &[tag, error]);
        let error = builder.inst_results(call)[0];
        builder.ins().jump(done, &[error]);
        builder.switch_to_block(done);
        return Ok(CallDispatch::Handled(builder.block_params(done)[0]));
    }
    if callee == "task.__cancel" {
        builder
            .ins()
            .call(core_refs["avocet_task_scope_cancel"], &[args[0].0]);
        // Void/`Unit` call returns 0 explicitly.
        return Ok(CallDispatch::Handled(builder.ins().iconst(types::I64, 0)));
    }
    if callee == "task.__await" {
        let slot =
            builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 16, 3));
        let output = builder.ins().stack_addr(ptr_ty, slot, 0);
        let call = builder
            .ins()
            .call(core_refs["avocet_task_await_words"], &[args[0].0, output]);
        let completed = builder.inst_results(call)[0];
        let trap = builder.ins().stack_load(types::I64, slot, 8);
        builder
            .ins()
            .call(core_refs["avocet_task_restore_trap"], &[trap]);
        let ready = builder.create_block();
        let joined = builder.create_block();
        let result_clif_ty = clif_val_ty(result_ty);
        builder.append_block_param(joined, result_clif_ty);
        let cancelled = builder.create_block();
        let abort = builder.create_block();
        let worker_failed = builder.ins().icmp_imm(IntCC::NotEqual, trap, 0);
        let check = builder.create_block();
        builder.ins().brif(worker_failed, abort, &[], check, &[]);
        builder.switch_to_block(check);
        builder.ins().brif(completed, ready, &[], cancelled, &[]);
        builder.switch_to_block(cancelled);
        let current = builder
            .ins()
            .call(core_refs["avocet_task_current_cancelled"], &[]);
        let current = builder.inst_results(current)[0];
        let zero = zero_value(builder, result_clif_ty);
        let unexpected = builder.create_block();
        builder
            .ins()
            .brif(current, joined, &[zero], unexpected, &[]);
        builder.switch_to_block(unexpected);
        let id = traps.register_assertion(
            assert_owner.to_string(),
            span,
            Some("awaited task was cancelled".into()),
        );
        let trap = if is_aot {
            traps.aot_operand(id)
        } else {
            i64::from(id)
        };
        let trap = builder.ins().iconst(types::I64, trap);
        builder.ins().call(rt.trap, &[trap]);
        builder.ins().jump(abort, &[]);
        builder.switch_to_block(abort);
        let zero = zero_value(builder, ret_clif_ty);
        builder.ins().return_(&[zero]);
        builder.switch_to_block(ready);
        let result = builder.ins().stack_load(result_clif_ty, slot, 0);
        if avocet_mir::needs_rc(result_ty) {
            builder.ins().call(rt.dup, &[result]);
        }
        builder.ins().jump(joined, &[result]);
        builder.switch_to_block(joined);
        return Ok(CallDispatch::Handled(builder.block_params(joined)[0]));
    }
    if callee == "task.is_cancelled" {
        let call = builder
            .ins()
            .call(core_refs["avocet_task_current_cancelled"], &[]);
        return Ok(CallDispatch::Handled(builder.inst_results(call)[0]));
    }
    Ok(CallDispatch::Unhandled)
}

/// Step 6: `$print` / `$println` builtins.
fn try_emit_print_call(
    builder: &mut FunctionBuilder<'_>,
    refs: &BodyRefs,
    callee: &str,
    args: &[(Value, Ty)],
) -> Result<CallDispatch, String> {
    if !matches!(callee, "$print" | "$println") {
        return Ok(CallDispatch::Unhandled);
    }
    let [(value, ty)] = args else {
        return Err("print expects one argument in native CFG".to_string());
    };
    let rt = &refs.rt;
    let print = match ty {
        Ty::Str => rt.print_str,
        Ty::Bool => rt.print_bool,
        Ty::F64 | Ty::F32 => rt.print_f64,
        _ => rt.print_i64,
    };
    // The tree translator prints an `f32` through its `f64` value.
    let value = if *ty == Ty::F32 {
        builder.ins().fpromote(types::F64, *value)
    } else {
        *value
    };
    let newline = builder
        .ins()
        .iconst(types::I64, i64::from(callee == "$println"));
    if let Some(print) = print {
        builder.ins().call(print, &[value, newline]);
    }
    // Void/`Unit` call returns 0 explicitly.
    Ok(CallDispatch::Handled(builder.ins().iconst(types::I64, 0)))
}

/// Step 7: Typed JSON encode/decode runtime calls.
fn try_emit_json_call(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    strings: &mut LocalStringSource<'_>,
    callee: &str,
    args: &[(Value, Ty)],
) -> Result<CallDispatch, String> {
    let Some(symbol) = jit_json::runtime_symbol(callee) else {
        return Ok(CallDispatch::Unhandled);
    };
    let [(value, _)] = args else {
        return Err("JSON expects one argument".into());
    };
    let (_, encoded_ty) = callee.split_once('$').expect("typed JSON call");
    let ty = serde_json::from_str(encoded_ty).map_err(|error| error.to_string())?;
    let schema = jit_json::descriptor(callee, config.meta.structs)?.expect("typed JSON call");
    let schema = strings.emit_static_string(builder, config.ptr_ty, &schema)?;
    let value = match (&ty, builder.func.dfg.value_type(*value)) {
        (Ty::F32, types::F64) => builder.ins().fdemote(types::F32, *value),
        (Ty::F64, types::F32) => builder.ins().fpromote(types::F64, *value),
        _ => *value,
    };
    let word = float_to_word(builder, value);
    let call = builder.ins().call(refs.core_refs[symbol], &[word, schema]);
    Ok(CallDispatch::Handled(builder.inst_results(call)[0]))
}

/// Resolves the optional runtime `FuncRef` required by a `SysOp`.
fn sys_ref(refs: &BodyRefs, op: jit_ownership::SysOp) -> Result<Option<FuncRef>, String> {
    match op.symbol() {
        Some(symbol) => refs
            .core_refs
            .get(symbol)
            .copied()
            .map(Some)
            .ok_or_else(|| format!("runtime symbol '{symbol}' was not imported")),
        None => Ok(None),
    }
}

/// Step 8: Top-level system/time/path calls (`native_sys_call`).
fn try_emit_sys_call(
    builder: &mut FunctionBuilder<'_>,
    refs: &BodyRefs,
    callee: &str,
    args: &[(Value, Ty)],
) -> Result<CallDispatch, String> {
    let Some(op) = jit_ownership::native_sys_call(callee) else {
        return Ok(CallDispatch::Unhandled);
    };
    let values: Vec<Value> = args.iter().map(|(value, _)| *value).collect();
    let value = jit_sys::emit_sys_op(builder, op, &values, sys_ref(refs, op)?)?;
    Ok(CallDispatch::Handled(value))
}

/// Step 9: Dot-prefixed native methods (`.method` on Sys, Duration, Pool, Map, List, Str, Core).
#[allow(clippy::too_many_arguments)]
fn try_emit_dot_method(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    traps: &mut TrapTable,
    callee: &str,
    args: &[(Value, Ty)],
    result_ty: &Ty,
    span: ByteSpan,
) -> Result<CallDispatch, String> {
    use jit_ownership::NativeMethod;

    let Some(method) = callee.strip_prefix('.') else {
        return Ok(CallDispatch::Unhandled);
    };
    let (kind, ..) = args
        .first()
        .and_then(|(_, recv_ty)| jit_ownership::native_method(recv_ty, method))
        .ok_or_else(|| format!("unsupported native CFG method '{method}'"))?;
    let value = match kind {
        NativeMethod::Sys(op) => {
            let values: Vec<Value> = args.iter().map(|(value, _)| *value).collect();
            jit_sys::emit_sys_op(builder, op, &values, sys_ref(refs, op)?)?
        }
        NativeMethod::DurationDiv => {
            let [(value, ty), (divisor, _)] = args else {
                return Err("Duration.div expects one argument".into());
            };
            let operand = |traps: &TrapTable, id: u32| {
                if config.is_aot {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                }
            };
            let overflow = traps.register_integer_overflow(span, ty.to_string());
            let zero = traps.register_division_by_zero(span);
            emit_checked_integer_binop(
                builder,
                refs.rt.trap,
                refs.rt.riscv64,
                config.ret_clif_ty,
                BinaryOp::Div,
                *value,
                *divisor,
                false,
                Some(operand(traps, overflow)),
                Some(operand(traps, zero)),
            )
        }
        NativeMethod::Arena(op) => emit_arena_method(builder, config, refs, traps, op, args, span)?,
        NativeMethod::MapKeys(_) | NativeMethod::MapGet | NativeMethod::MapRemove => {
            emit_map_method(builder, config, refs, kind, args, result_ty)?
        }
        NativeMethod::ListInsert
        | NativeMethod::ListPop
        | NativeMethod::ListRemove
        | NativeMethod::ListClear => {
            emit_list_method(builder, config, refs, kind, args, result_ty)?
        }
        NativeMethod::StrLen
        | NativeMethod::StrContains
        | NativeMethod::StrStartsWith
        | NativeMethod::ListLen
        | NativeMethod::ListPush
        | NativeMethod::Core(_)
        | NativeMethod::CoreShared(_) => emit_core_method(builder, config, refs, kind, args)?,
    };
    Ok(CallDispatch::Handled(value))
}

/// Step 9a: `Pool<T>` arena methods (`insert`, `set`, `get`, `remove`, `contains`, `len`,
/// `is_empty`, `clear`).
#[allow(clippy::too_many_arguments)]
fn emit_arena_method(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    traps: &mut TrapTable,
    op: jit_ownership::ArenaOp,
    args: &[(Value, Ty)],
    span: ByteSpan,
) -> Result<Value, String> {
    use jit_ownership::ArenaOp;

    let BodyConfig {
        meta,
        ptr_ty,
        ret_clif_ty,
        is_aot,
        ..
    } = *config;
    let (rt, core_refs) = (&refs.rt, &refs.core_refs);

    let elem =
        jit_ownership::pool_elem(&args[0].1).ok_or("arena method without a pool receiver")?;
    let layout = jit_ownership::pool_elem_supported(meta, &elem)?
        .root()
        .layout
        .clone();
    let rc = avocet_mir::needs_rc(&elem);
    let runtime = |symbol: &str| {
        core_refs
            .get(symbol)
            .copied()
            .ok_or_else(|| format!("runtime symbol '{symbol}' was not imported"))
    };
    let call = |builder: &mut FunctionBuilder<'_>, f: FuncRef, vals: &[Value]| {
        let call = builder.ins().call(f, vals);
        builder.inst_results(call).first().copied()
    };
    // An `Id` is an i128 CLIF value with the pool identity in its high word.
    // `isplit` names the two halves of the register pair; an i128 shift by 64
    // would lower to a generic shift sequence on x86-64.
    let split_id = |builder: &mut FunctionBuilder<'_>, id: Value| {
        let (raw, pool) = builder.ins().isplit(id);
        (pool, raw)
    };
    // Moves an operand into a slot laid out as the pool's descriptor says. The
    // pool takes a reference of its own; the operand keeps the caller's.
    let stage = |builder: &mut FunctionBuilder<'_>, value: Value| {
        // `none` is a zero word, also for a two-word `Id<T>?`.
        let value = if clif_val_ty(&elem) == types::I128
            && builder.func.dfg.value_type(value) == types::I64
        {
            builder.ins().uextend(types::I128, value)
        } else {
            value
        };
        if rc {
            builder.ins().call(rt.dup, &[value]);
        }
        let (slot, canary) = create_map_value_staging_slot(builder, &layout, ptr_ty);
        store_layout_value(builder, value, slot, 0, &elem);
        (slot, canary)
    };
    let verify = |builder: &mut FunctionBuilder<'_>, slot, canary| {
        if canary {
            emit_verify_map_slot_canary(builder, rt, slot, layout.size, Some(ret_clif_ty));
        }
    };
    let pool = args[0].0;
    let zero = builder.ins().iconst(types::I64, 0);
    Ok(match op {
        ArenaOp::Insert => {
            let (value, canary) = stage(builder, args[1].0);
            let id_slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                16,
                3,
            ));
            let id_out = builder.ins().stack_addr(ptr_ty, id_slot, 0);
            let status =
                call(builder, runtime(op.symbol())?, &[pool, value, id_out]).unwrap_or(zero);
            let trap_id = traps.register_pool_identity_exhausted(
                span,
                "pool_slot_identity_exhausted",
                "Pool.insert",
            );
            let operand = if is_aot {
                traps.aot_operand(trap_id)
            } else {
                i64::from(trap_id)
            };
            emit_pool_status_check(
                builder,
                rt.record_pool_exhaustion_context,
                rt.trap,
                ret_clif_ty,
                status,
                1,
                1,
                operand,
            );
            verify(builder, value, canary);
            builder.ins().stack_load(types::I128, id_slot, 0)
        }
        ArenaOp::Set if jit_ownership::trivial_word(&elem) => {
            // A trivial value needs no release, so the old one is not returned:
            // the value goes in a register and only a status comes back.
            let (id_pool, id_raw) = split_id(builder, args[1].0);
            let word = word_bits(builder, args[2].0);
            let symbol = op.word_symbol().ok_or("pool set without a word entry")?;
            let status =
                call(builder, runtime(symbol)?, &[pool, id_pool, id_raw, word]).unwrap_or(zero);
            // The word entry returns only `ARENA_OK`, `ARENA_STALE` (both go on)
            // or `ARENA_INVALID`, so one comparison leaves the hot path.
            let invalid =
                builder
                    .ins()
                    .icmp_imm(IntCC::Equal, status, i64::from(avocet_rt::ARENA_INVALID));
            let invariant_bb = builder.create_block();
            let cont_bb = builder.create_block();
            builder.set_cold_block(invariant_bb);
            builder.ins().brif(invalid, invariant_bb, &[], cont_bb, &[]);
            builder.switch_to_block(invariant_bb);
            emit_trap_return(builder, rt.trap, ret_clif_ty, INVARIANT_TRAP);
            builder.switch_to_block(cont_bb);
            let live = builder.ins().icmp_imm(IntCC::Equal, status, 0);
            builder.ins().uextend(types::I64, live)
        }
        ArenaOp::Set => {
            let (id_pool, id_raw) = split_id(builder, args[1].0);
            let (value, canary) = stage(builder, args[2].0);
            let status = call(
                builder,
                runtime(op.symbol())?,
                &[pool, id_pool, id_raw, value],
            )
            .unwrap_or(zero);
            let live = emit_pool_handle_check(builder, rt.trap, ret_clif_ty, status);
            verify(builder, value, canary);
            // The slot holds the displaced value, or the rejected one of a
            // stale handle.
            if rc {
                let old = load_layout_value(builder, value, 0, &elem);
                places::emit_value_drop(builder, config, refs, old, &elem);
            }
            builder.ins().uextend(types::I64, live)
        }
        ArenaOp::Get | ArenaOp::Remove => {
            let (id_pool, id_raw) = split_id(builder, args[1].0);
            let (out, canary) = create_map_value_staging_slot(builder, &layout, ptr_ty);
            let status = call(
                builder,
                runtime(op.symbol())?,
                &[pool, id_pool, id_raw, out],
            )
            .unwrap_or(zero);
            let live = emit_pool_handle_check(builder, rt.trap, ret_clif_ty, status);
            verify(builder, out, canary);
            let optional = Ty::Optional(Box::new(elem.clone()));
            let clif_ty = clif_val_ty(&optional);
            let some_bb = builder.create_block();
            let merge_bb = builder.create_block();
            builder.append_block_param(merge_bb, clif_ty);
            let none = zero_value(builder, clif_ty);
            builder.ins().brif(live, some_bb, &[], merge_bb, &[none]);
            builder.switch_to_block(some_bb);
            // The slot owns the value: a clone of `get`, the pool's own of
            // `remove`.
            let value = load_layout_value(builder, out, 0, &elem);
            let some = emit_map_make_some(builder, rt, meta, &optional, value);
            builder.ins().jump(merge_bb, &[some]);
            builder.switch_to_block(merge_bb);
            builder.block_params(merge_bb)[0]
        }
        ArenaOp::Contains => {
            let (id_pool, id_raw) = split_id(builder, args[1].0);
            call(builder, runtime(op.symbol())?, &[pool, id_pool, id_raw]).unwrap_or(zero)
        }
        ArenaOp::Len => call(builder, runtime(op.symbol())?, &[pool]).unwrap_or(zero),
        ArenaOp::IsEmpty => {
            let len = call(builder, runtime(op.symbol())?, &[pool]).unwrap_or(zero);
            let empty = builder.ins().icmp_imm(IntCC::Equal, len, 0);
            builder.ins().uextend(types::I64, empty)
        }
        ArenaOp::Clear => {
            builder.ins().call(runtime(op.symbol())?, &[pool]);
            // Void/`Unit` call returns 0 explicitly.
            zero
        }
    })
}

/// Step 9b: `Map` methods (`keys`, `get`, `remove`).
fn emit_map_method(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    kind: jit_ownership::NativeMethod,
    args: &[(Value, Ty)],
    result_ty: &Ty,
) -> Result<Value, String> {
    use jit_ownership::NativeMethod;

    match kind {
        NativeMethod::MapKeys(stride) => {
            let [(map, Ty::Map { .. })] = args else {
                return Err("invalid Map.keys arguments".into());
            };
            let stride = builder.ins().iconst(types::I64, stride as i64);
            let call = builder
                .ins()
                .call(refs.core_refs["avocet_map_keys_v1"], &[*map, stride]);
            Ok(builder.inst_results(call)[0])
        }
        NativeMethod::MapGet | NativeMethod::MapRemove => {
            let [(map, Ty::Map { .. }), (key, _)] = args else {
                return Err("invalid Map.get arguments".into());
            };
            let Ty::Map { value, .. } = &args[0].1 else {
                unreachable!("receiver checked above")
            };
            let runtime_fn = if kind == NativeMethod::MapGet {
                "avocet_map_get_owned_v1"
            } else {
                "avocet_map_remove_owned_v1"
            };
            emit_map_read(
                builder,
                &refs.rt,
                &refs.core_refs,
                config.meta,
                *map,
                *key,
                value,
                MapReadMode::Optional {
                    runtime_fn,
                    result_ty,
                    ret_clif_ty: config.ret_clif_ty,
                },
                config.ptr_ty,
            )
        }
        _ => unreachable!("non-map method routed to emit_map_method"),
    }
}

/// Step 9c: Specialized `List` mutation methods (`insert`, `pop`, `remove`, `clear`).
fn emit_list_method(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    kind: jit_ownership::NativeMethod,
    args: &[(Value, Ty)],
    result_ty: &Ty,
) -> Result<Value, String> {
    use jit_ownership::NativeMethod;

    let BodyConfig {
        meta,
        ptr_ty,
        ret_clif_ty,
        bounds_id,
        ..
    } = *config;
    let (rt, core_refs) = (&refs.rt, &refs.core_refs);

    match kind {
        NativeMethod::ListInsert => {
            let [(list, Ty::List(elem_ty)), (index, _), (element, element_ty)] = args else {
                return Err("invalid List.insert arguments".into());
            };
            let stride = list_element_stride(elem_ty, meta.structs);
            if avocet_mir::needs_rc(element_ty) {
                builder.ins().call(rt.dup, &[*element]);
            }
            let slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                stride.max(8) as u32,
                3,
            ));
            let value_ptr = builder.ins().stack_addr(ptr_ty, slot, 0);
            store_layout_value(builder, *element, value_ptr, 0, elem_ty);
            let size = builder.ins().iconst(types::I64, stride as i64);
            let call = builder.ins().call(
                core_refs["avocet_list_insert_bytes"],
                &[*list, *index, value_ptr, size],
            );
            let status = builder.inst_results(call)[0];
            let ok = builder.ins().icmp_imm(IntCC::Equal, status, 1);
            let success = builder.create_block();
            let failed = builder.create_block();
            builder.set_cold_block(failed);
            builder.ins().brif(ok, success, &[], failed, &[]);
            builder.switch_to_block(failed);
            let len = builder.ins().call(rt.list_len, &[*list]);
            let len = builder.inst_results(len)[0];
            let line = builder.ins().iconst(types::I32, 0);
            let col = builder.ins().iconst(types::I32, 0);
            builder
                .ins()
                .call(rt.list_bounds, &[*index, len, line, col]);
            if let Some(id) = bounds_id {
                let id = builder.ins().iconst(types::I64, i64::from(id));
                builder.ins().call(rt.trap, &[id]);
            }
            let zero = zero_value(builder, ret_clif_ty);
            builder.ins().return_(&[zero]);
            builder.switch_to_block(success);
            // Void/`Unit` call returns 0 explicitly.
            Ok(builder.ins().iconst(types::I64, 0))
        }
        NativeMethod::ListPop | NativeMethod::ListRemove => {
            let (list, elem_ty, index) = match (kind, args) {
                (NativeMethod::ListPop, [(list, Ty::List(elem_ty))]) => {
                    let len = builder.ins().call(rt.list_len, &[*list]);
                    let len = builder.inst_results(len)[0];
                    let index = builder.ins().iadd_imm(len, -1);
                    (*list, elem_ty, index)
                }
                (NativeMethod::ListRemove, [(list, Ty::List(elem_ty)), (index, _)]) => {
                    (*list, elem_ty, *index)
                }
                _ => return Err("invalid List removal arguments".into()),
            };
            let optional_clif_ty = clif_val_ty(result_ty);
            let stride = list_element_stride(elem_ty, meta.structs);
            let slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                stride.max(8) as u32,
                3,
            ));
            let zero_slot = builder.ins().iconst(types::I64, 0);
            builder.ins().stack_store(zero_slot, slot, 0);
            let out = builder.ins().stack_addr(ptr_ty, slot, 0);
            let size = builder.ins().iconst(types::I64, stride as i64);
            let call = builder.ins().call(
                core_refs["avocet_list_remove_bytes"],
                &[list, index, out, size],
            );
            let status = builder.inst_results(call)[0];
            let found = builder.ins().icmp_imm(IntCC::Equal, status, 1);
            let has_value = builder.create_block();
            let no_value = builder.create_block();
            let join = builder.create_block();
            builder.append_block_param(join, optional_clif_ty);
            builder.ins().brif(found, has_value, &[], no_value, &[]);
            builder.switch_to_block(has_value);
            let payload = load_layout_value(builder, out, 0, elem_ty);
            let some = emit_map_make_some(builder, rt, meta, result_ty, payload);
            builder.ins().jump(join, &[some]);
            builder.switch_to_block(no_value);
            let none = zero_value(builder, optional_clif_ty);
            builder.ins().jump(join, &[none]);
            builder.switch_to_block(join);
            Ok(builder.block_params(join)[0])
        }
        NativeMethod::ListClear => {
            let [(list, Ty::List(elem_ty))] = args else {
                return Err("invalid List.clear arguments".into());
            };
            let stride = list_element_stride(elem_ty, meta.structs);
            let slot = builder.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                stride.max(8) as u32,
                3,
            ));
            let out = builder.ins().stack_addr(ptr_ty, slot, 0);
            let size = builder.ins().iconst(types::I64, stride as i64);
            let head = builder.create_block();
            let body = builder.create_block();
            let done = builder.create_block();
            builder.ins().jump(head, &[]);
            builder.switch_to_block(head);
            let len_call = builder.ins().call(rt.list_len, &[*list]);
            let len = builder.inst_results(len_call)[0];
            let more = builder.ins().icmp_imm(IntCC::SignedGreaterThan, len, 0);
            builder.ins().brif(more, body, &[], done, &[]);
            builder.switch_to_block(body);
            let index = builder.ins().iadd_imm(len, -1);
            let zero_slot = builder.ins().iconst(types::I64, 0);
            builder.ins().stack_store(zero_slot, slot, 0);
            let removed = builder.ins().call(
                core_refs["avocet_list_remove_bytes"],
                &[*list, index, out, size],
            );
            let removed_status = builder.inst_results(removed)[0];
            let removed = builder.ins().icmp_imm(IntCC::Equal, removed_status, 1);
            let drop_bb = builder.create_block();
            let continue_bb = builder.create_block();
            builder.ins().brif(removed, drop_bb, &[], continue_bb, &[]);
            builder.switch_to_block(drop_bb);
            if avocet_mir::needs_rc(elem_ty) {
                let value = builder.ins().stack_load(types::I64, slot, 0);
                places::emit_value_drop(builder, config, refs, value, elem_ty);
            }
            builder.ins().jump(continue_bb, &[]);
            builder.switch_to_block(continue_bb);
            builder.ins().jump(head, &[]);
            builder.switch_to_block(done);
            // Void/`Unit` call returns 0 explicitly.
            Ok(builder.ins().iconst(types::I64, 0))
        }
        _ => unreachable!("non-list method routed to emit_list_method"),
    }
}

/// Step 9d: Core runtime methods (`StrLen`, `StrContains`, `StrStartsWith`, `ListLen`, `ListPush`,
/// `Core`, `CoreShared`).
fn emit_core_method(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    kind: jit_ownership::NativeMethod,
    args: &[(Value, Ty)],
) -> Result<Value, String> {
    use jit_ownership::NativeMethod;

    let BodyConfig { meta, ptr_ty, .. } = *config;
    let (rt, core_refs) = (&refs.rt, &refs.core_refs);

    let function = match kind {
        NativeMethod::StrLen => rt.str_len,
        NativeMethod::StrContains => rt.str_contains,
        NativeMethod::StrStartsWith => rt.str_starts_with,
        NativeMethod::ListLen => rt.list_len,
        NativeMethod::ListPush => rt.list_push,
        NativeMethod::Core(symbol) | NativeMethod::CoreShared(symbol) => *core_refs
            .get(symbol)
            .ok_or_else(|| format!("runtime symbol '{symbol}' was not imported"))?,
        NativeMethod::ListInsert
        | NativeMethod::ListPop
        | NativeMethod::ListRemove
        | NativeMethod::ListClear
        | NativeMethod::Sys(_)
        | NativeMethod::DurationDiv
        | NativeMethod::Arena(_)
        | NativeMethod::MapGet
        | NativeMethod::MapRemove
        | NativeMethod::MapKeys(_) => {
            unreachable!("handled above")
        }
    };
    // `f64` parameters of a runtime function take the float itself.
    let float_params: &[avocet_rt::CoreAbi] = match kind {
        NativeMethod::Core(symbol) | NativeMethod::CoreShared(symbol) => {
            avocet_rt::core_fn_index(symbol).map_or(&[], |idx| avocet_rt::CORE_FNS[idx].params)
        }
        _ => &[],
    };
    // A list keeps its own reference to a pushed string; the caller's stays its own.
    if kind == NativeMethod::ListPush
        && let [_, (element, element_ty)] = args
        && avocet_mir::needs_rc(element_ty)
    {
        builder.ins().call(rt.dup, &[*element]);
    }
    if kind == NativeMethod::ListPush
        && let [(_, Ty::List(elem_ty)), (element, _)] = args
        && list_element_stride(elem_ty, meta.structs) > 8
    {
        let stride = list_element_stride(elem_ty, meta.structs);
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            stride as u32,
            3,
        ));
        let value_ptr = builder.ins().stack_addr(ptr_ty, slot, 0);
        store_layout_value(builder, *element, value_ptr, 0, elem_ty);
        let size = builder.ins().iconst(types::I64, stride as i64);
        builder
            .ins()
            .call(rt.list_push_bytes, &[args[0].0, value_ptr, size]);
        // Void/`Unit` call returns 0 explicitly.
        return Ok(builder.ins().iconst(types::I64, 0));
    }
    // Runtime helpers take every other argument as a 64-bit word.
    let values: Vec<Value> = args
        .iter()
        .enumerate()
        .map(|(i, &(value, ref ty))| {
            let float_abi = matches!(float_params.get(i), Some(avocet_rt::CoreAbi::F64));
            if float_abi && *ty == Ty::F32 {
                builder.ins().fpromote(types::F64, value)
            } else if float_abi {
                value
            } else {
                float_to_word(builder, value)
            }
        })
        .collect();
    let call = builder.ins().call(function, &values);
    let result = match builder.inst_results(call).first() {
        Some(&result) => result,
        // Void/`Unit` runtime call returns 0 explicitly.
        None => builder.ins().iconst(types::I64, 0),
    };
    // A copied list of heap values shares its elements with the receiver.
    if let NativeMethod::CoreShared(_) = kind
        && let Some((_, Ty::List(elem))) = args.first()
        && avocet_mir::needs_rc(elem)
    {
        builder.ins().call(rt.list_dup_elems, &[result]);
    }
    Ok(result)
}

/// Step 10: Direct user/module function calls and `task.__scope$*` scoped calls.
#[allow(clippy::too_many_arguments)]
fn emit_direct_callee_call(
    builder: &mut FunctionBuilder<'_>,
    config: &BodyConfig<'_>,
    refs: &BodyRefs,
    traps: &mut TrapTable,
    callee: &str,
    args: &[(Value, Ty)],
    span: ByteSpan,
) -> Result<Value, String> {
    let BodyConfig {
        ret_clif_ty,
        is_aot,
        ..
    } = *config;
    let (rt, callee_refs, core_refs) = (&refs.rt, &refs.callee_refs, &refs.core_refs);

    let scope_target = jit_task::closure_call(callee).map(|(_, target)| target);
    let callee_ref = *callee_refs
        .get(scope_target.unwrap_or(callee))
        .ok_or_else(|| format!("unsupported native CFG callee '{callee}'"))?;
    let scope = scope_target.map(|_| {
        let call = builder
            .ins()
            .call(core_refs["avocet_task_scope_enter"], &[]);
        builder.inst_results(call)[0]
    });
    let mut values: Vec<Value> = scope
        .into_iter()
        .chain(args.iter().map(|(value, _)| *value))
        .collect();
    // `none` for an `Id<T>?` parameter is evaluated as a word; the callee takes the
    // zero `i128` handle (Week 97).
    let sig = builder.func.dfg.ext_funcs[callee_ref].signature;
    let params: Vec<Type> = builder.func.dfg.signatures[sig]
        .params
        .iter()
        .map(|p| p.value_type)
        .collect();
    for (value, param) in values.iter_mut().zip(params) {
        if param == types::I128 && builder.func.dfg.value_type(*value) == types::I64 {
            *value = builder.ins().uextend(types::I128, *value);
        }
    }
    let caller_site = (!is_aot && !config.meta.takes_call_site(callee)).then(|| {
        let site = traps.register_call_site(span);
        let site = builder.ins().iconst(types::I64, i64::from(site));
        let previous = builder.ins().call(rt.set_cs, &[site]);
        builder.inst_results(previous)[0]
    });
    let call = builder.ins().call(callee_ref, &values);
    let result = builder.inst_results(call)[0];
    // A violated `requires` names the call of the function that declares it.
    if let Some(site) = caller_site
        && callee.starts_with("$requires$")
    {
        builder.ins().call(rt.set_cs, &[site]);
    }
    if let Some(scope) = scope {
        let finished = builder
            .ins()
            .call(core_refs["avocet_task_scope_close"], &[scope]);
        let trap = builder.inst_results(finished)[0];
        builder
            .ins()
            .call(core_refs["avocet_task_restore_trap"], &[trap]);
    }
    if !is_aot {
        let trapped = builder.ins().call(rt.has_trap, &[]);
        let trapped = builder.inst_results(trapped)[0];
        let abort = builder.create_block();
        builder.set_cold_block(abort);
        let resume = builder.create_block();
        builder.ins().brif(trapped, abort, &[], resume, &[]);
        builder.switch_to_block(abort);
        let zero = zero_value(builder, ret_clif_ty);
        builder.ins().return_(&[zero]);
        builder.switch_to_block(resume);
    }
    Ok(result)
}
