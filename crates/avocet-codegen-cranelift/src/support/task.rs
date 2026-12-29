//! Native callback adapters and capture promotion for structured task scopes.

use avocet_hir::Ty;
use avocet_mir::{
    BasicBlock, BlockId, MirCfgBody, MirCfgLocal, MirCfgParam, MirInst, MirPlace, MirTerminator,
    ParamOwnership,
};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, FuncRef, InstBuilder, MemFlags, Type, Value, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Module};

use crate::cfg::{compile_native_cfg_body, frame_var_offset};
use crate::meta::ProgramMeta;
use crate::runtime::TrapTable;
use crate::runtime_abi::RtFuncs;
use crate::strings::StringSource;
use crate::support::ownership::MapDescriptorCache;
use crate::value_ops::clif_val_ty;

pub(crate) fn closure_call(callee: &str) -> Option<(&str, &str)> {
    let (kind, target) = callee.strip_prefix("task.__")?.split_once('$')?;
    matches!(kind, "scope" | "spawn" | "timeout").then_some((kind, target))
}

/// The timeout error representation: plain text, or the tag of a `Timeout(str)` variant.
pub(crate) fn timeout_variant(meta: &ProgramMeta<'_>, result: &Ty) -> Option<Option<i64>> {
    let Ty::Result { err, .. } = result else {
        return Some(None);
    };
    if **err == Ty::Str {
        return Some(None);
    }
    let name = err.named_type_name()?;
    let def = meta.enums.get(*meta.enum_by_name.get(name)?)?;
    def.variants.iter().enumerate().find_map(|(tag, variant)| {
        (variant.name == "Timeout"
            && matches!(&variant.kind,
            avocet_hir::HirEnumVariantKind::Tuple(tys) if tys == &[Ty::Str]))
        .then_some(Some(tag as i64))
    })
}

/// Concurrency-safety policy for task capture promotion (ADR-0025 Q3).
///
/// Reuses the structural ownership graph from [`ReleasePlan`](avocet_mir::ReleasePlan) instead of
/// maintaining a duplicate type classifier, while keeping thread-safety and atomic-RC eligibility
/// strictly separate from releasability: a valid `ReleasePlan` alone never implies that a value
/// may safely cross a `task.spawn` boundary.
fn concurrency_promotable(
    meta: &ProgramMeta<'_>,
    plan: &avocet_mir::ReleasePlan,
    node_id: avocet_mir::ReleaseId,
    depth: usize,
) -> bool {
    use avocet_mir::{ReleaseClass, RuntimeRelease};
    if depth >= 8 {
        return false;
    }
    let node = &plan.nodes[node_id];
    match &node.release {
        // Scoped handles are already rejected by `ReleasePlan`. Restrict to 1-word values for
        // the current word-sized task capture frame.
        ReleaseClass::Trivial => node.layout.size <= 8,
        // Verified thread-safe / atomic-RC runtime handles only.
        ReleaseClass::Runtime(
            RuntimeRelease::String
            | RuntimeRelease::Network
            | RuntimeRelease::Database
            | RuntimeRelease::Tensor,
        ) => true,
        // Non-thread-safe or unverified runtime handles remain excluded from task captures.
        ReleaseClass::Runtime(
            RuntimeRelease::Map
            | RuntimeRelease::Closure
            | RuntimeRelease::Pool
            | RuntimeRelease::PythonObject
            | RuntimeRelease::PythonError,
        ) => false,
        // Conservative list policy: scalar lists and string lists only.
        ReleaseClass::List(elem) => matches!(
            plan.nodes[*elem].release,
            ReleaseClass::Trivial | ReleaseClass::Runtime(RuntimeRelease::String)
        ),
        // Conservative record policy: non-generic structs whose fields all pass the concurrency
        // policy (gradually expandable after per-type thread-safety verification).
        ReleaseClass::Product { fields } => {
            meta.struct_def(&node.ty)
                .is_some_and(|s| s.generic_params.is_empty())
                && fields
                    .iter()
                    .all(|&(_, child)| concurrency_promotable(meta, plan, child, depth + 1))
        }
        // Conservative policy: tagged boxes remain excluded until verified.
        ReleaseClass::Variant { .. } => false,
    }
}

pub(crate) fn promotable(meta: &ProgramMeta<'_>, ty: &Ty, depth: usize) -> bool {
    let Ok(plan) = meta.plan_release(ty) else {
        return false;
    };
    concurrency_promotable(meta, &plan, plan.root, depth)
}

fn promote_plan_node(
    plan: &avocet_mir::ReleasePlan,
    node_id: avocet_mir::ReleaseId,
    builder: &mut FunctionBuilder<'_>,
    value: Value,
    atomic: FuncRef,
    strings: FuncRef,
    ptr_ty: Type,
) {
    use avocet_mir::{ReleaseClass, RuntimeRelease};
    let node = &plan.nodes[node_id];
    match &node.release {
        ReleaseClass::Trivial => {}
        ReleaseClass::List(elem)
            if matches!(
                plan.nodes[*elem].release,
                ReleaseClass::Runtime(RuntimeRelease::String)
            ) =>
        {
            let null = builder.ins().iconst(ptr_ty, 0);
            builder.ins().call(strings, &[value, null]);
        }
        ReleaseClass::Product { fields } => {
            builder.ins().call(atomic, &[value]);
            for &(offset, child) in fields {
                if !matches!(plan.nodes[child].release, ReleaseClass::Trivial) {
                    let child_val =
                        builder
                            .ins()
                            .load(ptr_ty, MemFlags::new(), value, offset as i32);
                    promote_plan_node(plan, child, builder, child_val, atomic, strings, ptr_ty);
                }
            }
        }
        _ => {
            builder.ins().call(atomic, &[value]);
        }
    }
}

pub(crate) fn promote_capture(
    meta: &ProgramMeta<'_>,
    builder: &mut FunctionBuilder<'_>,
    value: Value,
    ty: &Ty,
    atomic: FuncRef,
    strings: FuncRef,
    ptr_ty: Type,
) {
    let Ok(plan) = meta.plan_release(ty) else {
        return;
    };
    promote_plan_node(&plan, plan.root, builder, value, atomic, strings, ptr_ty);
}

/// Both adapters receive the owned heap frame from the task runtime. The callback borrows
/// captures while running on a worker, and the cleanup releases them after the scope joins.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_adapters<M: Module>(
    module: &mut M,
    target: FuncId,
    result_ty: &Ty,
    captures: &[Ty],
    meta: &ProgramMeta<'_>,
    rt: &RtFuncs,
    traps: &mut TrapTable,
    strings: StringSource<'_>,
    map_descriptors: &mut MapDescriptorCache,
    ptr_ty: Type,
) -> Result<(FuncId, FuncId), String> {
    let mut drop_sig = module.make_signature();
    drop_sig
        .params
        .extend((0..captures.len() + 1).map(|_| AbiParam::new(types::I64)));
    drop_sig.returns.push(AbiParam::new(types::I64));
    let drop_captures = module
        .declare_anonymous_function(&drop_sig)
        .map_err(|e| e.to_string())?;
    let params: Vec<_> = std::iter::once(result_ty)
        .chain(captures)
        .enumerate()
        .map(|(i, ty)| MirCfgParam {
            local: avocet_hir::LocalId(i),
            name: format!("capture_{i}"),
            // The adapter passes raw words, and a float has nothing to release.
            ty: if matches!(ty, Ty::F32 | Ty::F64) {
                Ty::I64
            } else {
                ty.clone()
            },
            is_mut: false,
            ownership: ParamOwnership::Owned,
        })
        .collect();
    let locals = params
        .iter()
        .map(|param| MirCfgLocal {
            id: param.local,
            name: param.name.clone(),
            ty: param.ty.clone(),
            is_mut: false,
            is_param: true,
            stack_promoted: false,
            borrowed: false,
            inline_arg: false,
        })
        .collect();
    let insts = params
        .iter()
        .filter(|p| avocet_mir::needs_rc(&p.ty))
        .map(|p| MirInst::Drop {
            place: MirPlace::Local {
                id: p.local,
                name: p.name.clone(),
            },
            ty: p.ty.clone(),
        })
        .collect();
    let cleanup = MirCfgBody {
        name: "task capture cleanup".into(),
        params,
        locals,
        return_type: Ty::Unit,
        temps: Vec::new(),
        blocks: vec![BasicBlock {
            id: BlockId(0),
            label: "entry".into(),
            insts,
            terminator: MirTerminator::Return { value: None },
        }],
        elided_rc_pairs: 0,
        control_flow: Default::default(),
    };
    let mut ctx = module.make_context();
    let mut builder_ctx = FunctionBuilderContext::new();
    compile_native_cfg_body(
        module,
        &mut ctx,
        &mut builder_ctx,
        drop_captures,
        &cleanup,
        None,
        None,
        meta,
        rt,
        traps,
        strings,
        map_descriptors,
        ptr_ty,
        false,
    )?;

    let mut results = Vec::new();
    for (callee, polling) in [(target, true), (drop_captures, false)] {
        ctx.clear();
        ctx.func.signature = module.make_signature();
        ctx.func.signature.params.push(AbiParam::new(ptr_ty));
        if polling {
            ctx.func.signature.returns.push(AbiParam::new(types::I64));
        }
        let adapter = module
            .declare_anonymous_function(&ctx.func.signature)
            .map_err(|e| e.to_string())?;
        let callee = module.declare_func_in_func(callee, &mut ctx.func);
        let take = avocet_rt::core_fn_index("avocet_task_take_trap").unwrap();
        let take = module.declare_func_in_func(rt.core[take], &mut ctx.func);
        let cancel = avocet_rt::core_fn_index("avocet_task_cancel_siblings").unwrap();
        let cancel = module.declare_func_in_func(rt.core[cancel], &mut ctx.func);
        let completed = avocet_rt::core_fn_index("avocet_task_last_run_completed").unwrap();
        let completed = module.declare_func_in_func(rt.core[completed], &mut ctx.func);
        let mut builder = FunctionBuilder::new(&mut ctx.func, &mut builder_ctx);
        let entry = builder.create_block();
        builder.append_block_params_for_function_params(entry);
        builder.switch_to_block(entry);
        let frame = builder.block_params(entry)[0];
        let mut args: Vec<_> = (0..captures.len())
            .map(|index| {
                let float = polling && matches!(captures[index], Ty::F32 | Ty::F64);
                builder.ins().load(
                    if float {
                        clif_val_ty(&captures[index])
                    } else {
                        types::I64
                    },
                    MemFlags::new(),
                    frame,
                    frame_var_offset(index as u32),
                )
            })
            .collect();
        if !polling {
            let result = builder.ins().load(types::I64, MemFlags::new(), frame, 0);
            args.insert(0, result);
        }
        let call = builder.ins().call(callee, &args);
        if polling {
            let result = builder.inst_results(call)[0];
            let completed = builder.ins().call(completed, &[]);
            let completed = builder.inst_results(completed)[0];
            let trap = builder.ins().call(take, &[]);
            let trap = builder.inst_results(trap)[0];
            builder.ins().store(MemFlags::new(), result, frame, 0);
            builder.ins().store(MemFlags::new(), trap, frame, 8);
            let trapped = builder.ins().icmp_imm(IntCC::NotEqual, trap, 0);
            let failed = builder.create_block();
            let done = builder.create_block();
            if matches!(result_ty, Ty::Result { .. }) {
                let inspect = builder.create_block();
                let nonnull = builder.ins().icmp_imm(IntCC::NotEqual, result, 0);
                let check = builder.create_block();
                builder.ins().brif(trapped, failed, &[], check, &[]);
                builder.switch_to_block(check);
                builder.ins().brif(nonnull, inspect, &[], done, &[]);
                builder.switch_to_block(inspect);
                let tag = builder.ins().load(types::I64, MemFlags::new(), result, 0);
                let error = builder.ins().icmp_imm(IntCC::Equal, tag, 1);
                builder.ins().brif(error, failed, &[], done, &[]);
            } else {
                builder.ins().brif(trapped, failed, &[], done, &[]);
            }
            builder.switch_to_block(failed);
            builder.ins().call(cancel, &[]);
            builder.ins().jump(done, &[]);
            builder.switch_to_block(done);
            let status = builder.ins().iadd_imm(completed, -1);
            builder.ins().return_(&[status]);
        } else {
            builder.ins().return_(&[]);
        }
        builder.seal_all_blocks();
        builder.finalize();
        module
            .define_function(adapter, &mut ctx)
            .map_err(|e| e.to_string())?;
        results.push(adapter);
    }
    Ok((results[0], results[1]))
}
