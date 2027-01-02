//! Shared Cranelift native CFG lowering used by both JIT and AOT backends.

mod calls;
pub(crate) mod fbip;
mod insts;
mod places;
mod prepare;
mod rvalues;
mod slots;
mod state;

pub(crate) use fbip::{
    compile_fbip_unique_leaf_fn, contracted_fbip_general, is_leaf_fbip_candidate, use_fbip_cfg_path,
};
pub(crate) use state::frame_var_offset;
use state::{AsyncFrameLayout, BodyBindings, BodyConfig, DescriptorTarget};

use avocet_mir::{MirBlock, MirCfgBody, MirFn, source_method_name};
use cranelift_codegen::ir::{
    AbiParam, InstBuilder, MemFlags, StackSlotData, StackSlotKind, Type, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Module};

use crate::meta::ProgramMeta;
use crate::runtime::TrapTable;
use crate::runtime_abi::RtFuncs;
use crate::strings::StringSource;
use crate::support::ownership::MapDescriptorCache;
use crate::support::trap_sites::{
    JitCallSiteSource, attach_aot_call_site_traps, attach_jit_call_site_traps, attach_trap_sites,
};
use crate::support::{
    contracts as jit_contracts, ownership as jit_ownership, unused_loads as jit_unused_loads,
};
use crate::value_ops::{clif_val_ty, zero_value};

#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_native_cfg_fn<M: Module>(
    module: &mut M,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    func_id: FuncId,
    mir_fn: &MirFn,
    meta: &ProgramMeta<'_>,
    rt_funcs: &RtFuncs,
    traps: &mut TrapTable,
    string_src: StringSource<'_>,
    map_descriptors: &mut MapDescriptorCache,
    ptr_ty: Type,
) -> Result<(), String> {
    if mir_fn.sig.is_async {
        let cfg = &mir_fn.cfg;
        let mut poll_sig = module.make_signature();
        poll_sig.params.push(AbiParam::new(ptr_ty));
        poll_sig.returns.push(AbiParam::new(types::I64));
        let poll = module
            .declare_anonymous_function(&poll_sig)
            .map_err(|e| e.to_string())?;
        compile_native_cfg_body(
            module,
            ctx,
            builder_ctx,
            poll,
            cfg,
            Some(&mir_fn.body),
            Some(mir_fn),
            meta,
            rt_funcs,
            traps,
            string_src,
            map_descriptors,
            ptr_ty,
            true,
        )?;

        ctx.clear();
        ctx.func.signature = module.make_signature();
        for param in &cfg.params {
            let param_ty = if param.is_mut {
                ptr_ty
            } else {
                clif_val_ty(&param.ty)
            };
            ctx.func.signature.params.push(AbiParam::new(param_ty));
        }
        ctx.func
            .signature
            .returns
            .push(AbiParam::new(clif_val_ty(&mir_fn.sig.return_type)));
        let run_idx = avocet_rt::core_fn_index("avocet_task_run").expect("task run is declared");
        let run = module.declare_func_in_func(rt_funcs.core[run_idx], &mut ctx.func);
        let poll = module.declare_func_in_func(poll, &mut ctx.func);
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        let layout = AsyncFrameLayout::new(cfg);
        let frame_size = layout.size;
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            u32::try_from(frame_size).map_err(|_| "async frame is too large")?,
            3,
        ));
        let zero = builder.ins().iconst(types::I64, 0);
        for offset in (0..frame_size).step_by(8) {
            builder.ins().stack_store(zero, slot, offset as i32);
        }
        let args = builder.block_params(entry).to_vec();
        // The body works on a copy of a `mut` argument in the frame. The caller waits here, so
        // its place cannot be used before the final value is stored back, also on cancellation.
        let mut updated = Vec::new();
        for (param, arg) in cfg.params.iter().zip(args) {
            let offset = layout
                .local(cfg, param.local)
                .ok_or("missing async parameter slot")?;
            let value = if param.is_mut {
                let ty = clif_val_ty(&param.ty);
                updated.push((arg, ty, offset));
                builder.ins().load(ty, MemFlags::new(), arg, 0)
            } else {
                arg
            };
            builder.ins().stack_store(value, slot, offset);
        }
        let addr = builder.ins().stack_addr(ptr_ty, slot, 0);
        let poll_addr = builder.ins().func_addr(ptr_ty, poll);
        let call = builder.ins().call(run, &[poll_addr, addr]);
        let completed = builder.inst_results(call)[0];
        for (place, ty, offset) in updated {
            let value = builder.ins().stack_load(ty, slot, offset);
            builder.ins().store(MemFlags::new(), value, place, 0);
        }
        let result_ty = clif_val_ty(&cfg.return_type);
        let result = builder.ins().stack_load(result_ty, slot, 0);
        let none = zero_value(&mut builder, result_ty);
        let result = builder.ins().select(completed, result, none);
        builder.ins().return_(&[result]);
        builder.seal_all_blocks();
        builder.finalize();
        return module
            .define_function(func_id, ctx)
            .map_err(|e| e.to_string());
    }
    compile_native_cfg_body(
        module,
        ctx,
        builder_ctx,
        func_id,
        &mir_fn.cfg,
        Some(&mir_fn.body),
        Some(mir_fn),
        meta,
        rt_funcs,
        traps,
        string_src,
        map_descriptors,
        ptr_ty,
        false,
    )
}

/// Emits one CFG body (a function or an inline `test`) with native ownership lowering.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_native_cfg_body<M: Module>(
    module: &mut M,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    func_id: FuncId,
    cfg: &MirCfgBody,
    source_body: Option<&MirBlock>,
    // The function whose contracts the CFG checks.
    contracted: Option<&MirFn>,
    meta: &ProgramMeta<'_>,
    rt_funcs: &RtFuncs,
    traps: &mut TrapTable,
    mut string_src: StringSource<'_>,
    map_descriptors: &mut MapDescriptorCache,
    ptr_ty: Type,
    polling: bool,
) -> Result<(), String> {
    let adapters = prepare::compile_body_adapters(
        module,
        cfg,
        meta,
        rt_funcs,
        traps,
        &mut string_src,
        map_descriptors,
        ptr_ty,
    )?;
    let config = BodyConfig {
        cfg,
        meta,
        ptr_ty,
        ret_val_ty: clif_val_ty(&cfg.return_type),
        // A poll function returns its status; the result goes into the frame.
        ret_clif_ty: if polling {
            types::I64
        } else {
            clif_val_ty(&cfg.return_type)
        },
        is_aot: matches!(string_src, StringSource::Aot(_)),
        polling,
        assert_owner: cfg
            .name
            .strip_prefix("test \"")
            .and_then(|name| name.strip_suffix('"'))
            .unwrap_or("<function>"),
        bounds_id: (!matches!(string_src, StringSource::Aot(_)))
            .then(|| traps.register_list_bounds()),
    };
    let trap_plan = prepare::preregister_traps(&config, contracted, traps)?;

    ctx.clear();
    ctx.func.signature = module.make_signature();
    if polling {
        ctx.func.signature.params.push(AbiParam::new(ptr_ty));
    } else {
        for p in &cfg.params {
            let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
            ctx.func.signature.params.push(AbiParam::new(param_ty));
        }
    }
    ctx.func
        .signature
        .returns
        .push(AbiParam::new(config.ret_clif_ty));

    let refs = prepare::declare_body_refs(
        module,
        &mut ctx.func,
        &config,
        rt_funcs,
        map_descriptors,
        adapters,
    )?;
    let mut fused_dot = prepare::analyze_fused_dot(cfg, meta, source_body);
    let mut local_strings = string_src.bind_in_func(module, &mut ctx.func);
    let mut descriptors = DescriptorTarget {
        module,
        rt_funcs,
        map_descriptors,
    };

    {
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
        let bindings = BodyBindings::init(&mut builder, &config)?;

        for (bb_idx, bb) in cfg.blocks.iter().enumerate() {
            insts::emit_block(
                &mut builder,
                &config,
                &refs,
                &bindings,
                &trap_plan,
                &mut fused_dot,
                &mut descriptors,
                traps,
                &mut local_strings,
                bb_idx,
                bb,
            )?;
        }

        builder.seal_all_blocks();
        builder.finalize();
    }

    jit_unused_loads::remove_unused_slot_loads(&mut ctx.func);
    let call_site = cfg
        .params
        .iter()
        .position(|p| p.name == "$call_site")
        .map(|idx| -> Result<JitCallSiteSource, String> {
            if config.polling {
                let offset = AsyncFrameLayout::new(cfg)
                    .local(cfg, cfg.params[idx].local)
                    .ok_or_else(|| "missing async $call_site slot".to_string())?;
                Ok(JitCallSiteSource::AsyncFrameOffset(offset))
            } else {
                Ok(JitCallSiteSource::Param(idx))
            }
        })
        .transpose()?;
    if config.is_aot {
        attach_aot_call_site_traps(
            module,
            &mut ctx.func,
            call_site,
            rt_funcs,
            traps,
            &cfg.source,
            ptr_ty,
            true,
        )?;
        attach_trap_sites(module, &mut ctx.func, rt_funcs, traps, &cfg.source, ptr_ty)?;
    } else {
        attach_jit_call_site_traps(module, &mut ctx.func, call_site, rt_funcs)?;
    }
    module.define_function(func_id, ctx).map_err(|e| {
        format!(
            "failed to compile native CFG function '{}': {e:?}",
            cfg.name
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_user_fn<M: Module>(
    module: &mut M,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    func_id: FuncId,
    mir_fn: &MirFn,
    meta: &ProgramMeta<'_>,
    rt_funcs: &RtFuncs,
    traps: &mut TrapTable,
    string_src: StringSource<'_>,
    map_descriptors: &mut MapDescriptorCache,
    ptr_ty: Type,
) -> Result<(), String> {
    let owned = meta.owned_cfg_fns.contains(&func_id);
    // An async function runs in a poll frame, which only the ownership-aware path builds.
    if mir_fn.sig.is_async && !owned {
        return Err(unsupported_fn(mir_fn));
    }
    // An FBIP method that native bodies may call releases its values like an FBIP function;
    // the tree body counts no references and would leak the receiver it reuses.
    if use_fbip_cfg_path(mir_fn) && meta.cfg_callees.values().any(|(id, _)| *id == func_id) {
        return compile_native_cfg_fn(
            module,
            ctx,
            builder_ctx,
            func_id,
            mir_fn,
            meta,
            rt_funcs,
            traps,
            string_src,
            map_descriptors,
            ptr_ty,
        );
    }
    // `requires` around an FBIP body that consumes the arguments it is passed, like any FBIP
    // function.
    if let Some(body) = contracted_fbip_general(mir_fn) {
        let mut sig = module.make_signature();
        for p in &mir_fn.sig.params {
            let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
            sig.params.push(AbiParam::new(param_ty));
        }
        sig.returns
            .push(AbiParam::new(clif_val_ty(&mir_fn.sig.return_type)));
        let body_id = module
            .declare_anonymous_function(&sig)
            .map_err(|e| e.to_string())?;
        let is_aot = matches!(string_src, StringSource::Aot(_));
        compile_native_cfg_fn(
            module,
            ctx,
            builder_ctx,
            body_id,
            &body,
            meta,
            rt_funcs,
            traps,
            string_src,
            map_descriptors,
            ptr_ty,
        )?;
        return jit_contracts::compile_requires_wrapper(
            module,
            ctx,
            builder_ctx,
            func_id,
            mir_fn,
            body_id,
            meta,
            rt_funcs,
            traps,
            is_aot,
            ptr_ty,
        );
    }
    if owned {
        return compile_native_cfg_fn(
            module,
            ctx,
            builder_ctx,
            func_id,
            mir_fn,
            meta,
            rt_funcs,
            traps,
            string_src,
            map_descriptors,
            ptr_ty,
        );
    }
    Err(unsupported_fn(mir_fn))
}

/// What native code generation does not support in `mir_fn`.
fn unsupported_fn(mir_fn: &MirFn) -> String {
    match jit_ownership::rejection(&mir_fn.cfg) {
        Some(rejection) => format!(
            "native code generation does not support {} in '{}' yet",
            rejection.what,
            source_method_name(&mir_fn.sig.name)
        ),
        None => format!(
            "native code generation does not support '{}' yet",
            source_method_name(&mir_fn.sig.name)
        ),
    }
}
