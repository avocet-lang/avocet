//! Runtime layout selection and callable adapters for native values.

use avocet_hir::Ty;
use avocet_mir::{ReleaseClass, ReleasePlan, RuntimeRelease};
use avocet_rt::MapKeyKind;
use cranelift_codegen::ir::{AbiParam, InstBuilder, Signature, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Module};

use crate::meta::ProgramMeta;
use crate::runtime_abi::RtFuncs;
use crate::value_ops::{clif_val_ty, load_layout_value};

/// Whether `ty` is a `Map<str, V>` value type supported by the JSON serializer (`jit_json.rs`).
pub(crate) fn json_map_value_supported(ty: &Ty) -> bool {
    matches!(
        ty,
        Ty::Str | Ty::I64 | Ty::U64 | Ty::Bool | Ty::F64 | Ty::F32 | Ty::Unit
    ) || matches!(ty, Ty::List(elem) if **elem == Ty::Str || !avocet_mir::needs_rc(elem))
        || matches!(ty, Ty::Map { key, .. } if map_key(key))
}

pub(crate) fn map_key_kind(ty: &Ty) -> Option<MapKeyKind> {
    match ty {
        Ty::I64 | Ty::U64 | Ty::Bool => Some(MapKeyKind::Scalar),
        Ty::Str => Some(MapKeyKind::String),
        _ => None,
    }
}

pub(crate) fn map_key(ty: &Ty) -> bool {
    avocet_mir::map_value::is_supported_map_key(ty)
}

/// Returns the direct `CORE_FNS` drop symbol for a [`ReleasePlan`] when one exists (runtime
/// handles other than `str` and lists of closures). All other managed plans use either inline
/// fast-path list/str drops or `compile_planned_release`.
pub(crate) fn drop_symbol_from_plan(plan: &ReleasePlan) -> Option<&'static str> {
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
pub(crate) fn drop_symbol(meta: &ProgramMeta<'_>, ty: &Ty) -> Option<&'static str> {
    let plan = meta.plan_release(ty).ok()?;
    drop_symbol_from_plan(&plan)
}

pub(crate) fn is_native_handle_call(callee: &str) -> bool {
    matches!(callee, "std.process.run" | "std.fs.write_bytes")
        || ["std.net.", "std.http.", "std.db.", "std.tensor."]
            .iter()
            .any(|prefix| callee.starts_with(prefix))
}

pub(crate) fn closure_target(callee: &str) -> Option<&str> {
    callee.strip_prefix("value.__closure$")
}

/// A call argument or stored value in the representation of its declared type `ty`:
/// a float literal at the declared width, a literal `none` as a whole `Id<T>?`.
pub(crate) fn coerce_arg(
    b: &mut FunctionBuilder<'_>,
    value: cranelift_codegen::ir::Value,
    ty: &Ty,
) -> cranelift_codegen::ir::Value {
    match (b.func.dfg.value_type(value), ty) {
        (types::F64, Ty::F32) => b.ins().fdemote(types::F32, value),
        (types::F32, Ty::F64) => b.ins().fpromote(types::F64, value),
        (types::I64, ty) if clif_val_ty(ty) == types::I128 => b.ins().uextend(types::I128, value),
        _ => value,
    }
}

pub(crate) fn signature(mut sig: Signature, params: &[Ty], ret: &Ty) -> Signature {
    sig.params.push(AbiParam::new(types::I64));
    sig.params
        .extend(params.iter().map(|ty| AbiParam::new(clif_val_ty(ty))));
    sig.returns.push(AbiParam::new(clif_val_ty(ret)));
    sig
}

/// The entry of a closure of `target`: it takes the closure and the call's arguments, adds the
/// reference an owned parameter consumes, loads the captures from the environment laid out as
/// `env` and calls `target`.
pub(crate) fn compile_adapter<M: Module>(
    module: &mut M,
    rt: &RtFuncs,
    target: FuncId,
    ty: &Ty,
    captures: &[Ty],
    env: Option<&avocet_hir::MemoryLayout>,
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
    let env_fn = avocet_rt::core_fn_index("avocet_closure_env_v1")
        .ok_or("missing runtime function avocet_closure_env_v1")?;
    let env_fn = module.declare_func_in_func(rt.core[env_fn], &mut ctx.func);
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
    if let Some(env) = env {
        let call = b.ins().call(env_fn, &[closure]);
        let values = b.inst_results(call)[0];
        for (ty, offset) in captures.iter().zip(&env.field_offsets) {
            args.push(load_layout_value(&mut b, values, *offset as i32, ty));
        }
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
