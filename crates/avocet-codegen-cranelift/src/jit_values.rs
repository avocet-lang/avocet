//! Runtime layout selection and callable adapters for native values.

use avocet_hir::Ty;
use avocet_mir::{ReleaseClass, ReleasePlan, RuntimeRelease};
use avocet_rt::{MapKeyKind, ValueKind};
use cranelift_codegen::ir::{AbiParam, InstBuilder, Signature, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::Module;

use super::{FuncId, ProgramMeta, RtFuncs, clif_val_ty};

/// Maps a concrete [`ReleasePlan`] to a built-in 1-word closure capture [`ValueKind`], or `None`
/// when the capture uses a compiled release function (`ValueKind::Released`).
pub(super) fn value_kind_from_plan(plan: &ReleasePlan) -> Option<ValueKind> {
    let root = plan.root();
    if root.layout.size > 8 {
        return None;
    }
    match &root.release {
        ReleaseClass::Trivial => Some(ValueKind::Scalar),
        ReleaseClass::Runtime(RuntimeRelease::String) => Some(ValueKind::String),
        ReleaseClass::Runtime(RuntimeRelease::Map) => Some(ValueKind::Map),
        ReleaseClass::Runtime(RuntimeRelease::Closure) => Some(ValueKind::Closure),
        ReleaseClass::Runtime(RuntimeRelease::PythonObject) => Some(ValueKind::PythonObject),
        ReleaseClass::Runtime(RuntimeRelease::PythonError) => Some(ValueKind::PythonError),
        ReleaseClass::List(elem) => match &plan.nodes[*elem].release {
            ReleaseClass::Runtime(RuntimeRelease::String) => Some(ValueKind::StringList),
            ReleaseClass::Trivial => Some(ValueKind::List),
            _ => None,
        },
        _ => None,
    }
}

/// Convenience wrapper deriving [`ValueKind`] from `meta`'s cached [`ReleasePlanner`].
pub(super) fn value_kind(meta: &ProgramMeta<'_>, ty: &Ty) -> Option<ValueKind> {
    let plan = meta.plan_release(ty).ok()?;
    value_kind_from_plan(&plan)
}

/// Whether `ty` is a `Map<str, V>` value type supported by the JSON serializer (`jit_json.rs`).
pub(super) fn json_map_value_supported(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Str | Ty::I64 | Ty::U64 | Ty::Bool | Ty::F64 | Ty::F32 | Ty::Unit
    ) || matches!(ty, Ty::List(elem) if **elem == Ty::Str || !avocet_mir::needs_rc(elem))
        || matches!(ty, Ty::Map { key, .. } if map_key(key))
}

pub(super) fn map_key_kind(ty: &Ty) -> Option<MapKeyKind> {
    match ty {
        Ty::I64 | Ty::U64 | Ty::Bool => Some(MapKeyKind::Scalar),
        Ty::Str => Some(MapKeyKind::String),
        _ => None,
    }
}

pub(super) fn map_key(ty: &Ty) -> bool {
    avocet_mir::map_value::is_supported_map_key(ty)
}

/// Returns the direct `CORE_FNS` drop symbol for a [`ReleasePlan`] when one exists (runtime
/// handles other than `str` and lists of closures). All other managed plans use either inline
/// fast-path list/str drops or `compile_planned_release`.
pub(super) fn drop_symbol_from_plan(plan: &ReleasePlan) -> Option<&'static str> {
    match &plan.root().release {
        ReleaseClass::Runtime(RuntimeRelease::String) => None,
        ReleaseClass::Runtime(kind) => Some(kind.clone().drop_symbol()),
        ReleaseClass::List(elem)
            if matches!(
                plan.nodes[*elem].release,
                ReleaseClass::Runtime(RuntimeRelease::Closure)
            ) =>
        {
            Some("avocet_list_drop_closures")
        }
        _ => None,
    }
}

/// Convenience wrapper deriving the direct `CORE_FNS` drop symbol from `meta`'s cached
/// [`ReleasePlanner`].
pub(super) fn drop_symbol(meta: &ProgramMeta<'_>, ty: &Ty) -> Option<&'static str> {
    let plan = meta.plan_release(ty).ok()?;
    drop_symbol_from_plan(&plan)
}

pub(super) fn is_native_handle_call(callee: &str) -> bool {
    matches!(callee, "std.process.run" | "std.fs.write_bytes")
        || ["std.net.", "std.http.", "std.db.", "std.tensor."]
            .iter()
            .any(|prefix| callee.starts_with(prefix))
}

pub(super) fn closure_target(callee: &str) -> Option<&str> {
    callee.strip_prefix("value.__closure$")
}

pub(super) fn from_word(
    b: &mut FunctionBuilder<'_>,
    word: cranelift_codegen::ir::Value,
    ty: &Ty,
) -> cranelift_codegen::ir::Value {
    use cranelift_codegen::ir::MemFlags;
    match ty {
        Ty::F64 => b.ins().bitcast(types::F64, MemFlags::new(), word),
        Ty::F32 => {
            let word = b.ins().ireduce(types::I32, word);
            b.ins().bitcast(types::F32, MemFlags::new(), word)
        }
        _ => word,
    }
}

pub(super) fn coerce_float(
    b: &mut FunctionBuilder<'_>,
    value: cranelift_codegen::ir::Value,
    ty: &Ty,
) -> cranelift_codegen::ir::Value {
    match (b.func.dfg.value_type(value), ty) {
        (types::F64, Ty::F32) => b.ins().fdemote(types::F32, value),
        (types::F32, Ty::F64) => b.ins().fpromote(types::F64, value),
        _ => value,
    }
}

pub(super) fn signature(mut sig: Signature, params: &[Ty], ret: &Ty) -> Signature {
    sig.params.push(AbiParam::new(types::I64));
    sig.params
        .extend(params.iter().map(|ty| AbiParam::new(clif_val_ty(ty))));
    sig.returns.push(AbiParam::new(clif_val_ty(ret)));
    sig
}

pub(super) fn compile_adapter<M: Module>(
    module: &mut M,
    rt: &RtFuncs,
    target: FuncId,
    ty: &Ty,
    captures: &[Ty],
    owned: &[bool],
) -> Result<FuncId, String> {
    let Ty::Fn { params, ret } = ty else {
        return Err("closure constructor must produce a function value".into());
    };
    let mut ctx = module.make_context();
    ctx.func.signature = signature(module.make_signature(), params, ret);
    let id = module
        .declare_anonymous_function(&ctx.func.signature)
        .map_err(|e| e.to_string())?;
    let target = module.declare_func_in_func(target, &mut ctx.func);
    let capture = avocet_rt::core_fn_index("avocet_closure_capture").unwrap();
    let capture = module.declare_func_in_func(rt.core[capture], &mut ctx.func);
    let dup = module.declare_func_in_func(rt.dup, &mut ctx.func);
    let mut fctx = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut ctx.func, &mut fctx);
    let block = b.create_block();
    b.append_block_params_for_function_params(block);
    b.switch_to_block(block);
    let values = b.block_params(block);
    let closure = values[0];
    let mut args = values[1..].to_vec();
    for (&arg, &owned) in args.iter().zip(owned) {
        if owned {
            b.ins().call(dup, &[arg]);
        }
    }
    for (index, ty) in captures.iter().enumerate() {
        let index = b.ins().iconst(types::I64, index as i64);
        let call = b.ins().call(capture, &[closure, index]);
        let word = b.inst_results(call)[0];
        args.push(from_word(&mut b, word, ty));
    }
    let call = b.ins().call(target, &args);
    let result = b.inst_results(call)[0];
    b.ins().return_(&[result]);
    b.seal_all_blocks();
    b.finalize();
    module
        .define_function(id, &mut ctx)
        .map_err(|e| e.to_string())?;
    Ok(id)
}
