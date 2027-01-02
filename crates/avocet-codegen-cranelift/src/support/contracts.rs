//! Contract checks of functions compiled from CFG MIR (RFC-0030).
//!
//! The CFG of a function calls the function generated for each clause and checks the result, so
//! clauses need no code of their own here. One case stays apart: a function that updates its
//! argument in place takes a path for bodies without calls, and a wrapper checks its `requires`
//! clauses before it.

use std::collections::HashMap;

use avocet_mir::{
    ContractCheckKind, MirCfgArg, MirContract, MirFn, MirInst, MirOperand, MirPlace, MirRvalue,
};
use avocet_parser::ContractKind;
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlags, Type, Value, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{FuncId, Module};

use crate::checked_ops::emit_native_check;
use crate::meta::ProgramMeta;
use crate::runtime::TrapTable;
use crate::runtime_abi::RtFuncs;
use crate::support::trap_sites::{
    JitCallSiteSource, attach_aot_call_site_traps, attach_jit_call_site_traps,
};
use crate::value_ops::{clif_val_ty, zero_value};

/// Registers the trap of `clause`, a `requires` or `ensures` of `f`, and returns the operand to
/// raise it with.
pub(crate) fn register_clause_trap(
    f: &MirFn,
    clause: &MirContract,
    traps: &mut TrapTable,
    is_aot: bool,
) -> i64 {
    let mut sig = f.sig.clone();
    sig.name = avocet_mir::source_method_name(&f.sig.name).to_string();
    let symbol = sig.to_context_symbol();
    let (name, text) = (sig.name, clause.raw_text.clone());
    let linked = avocet_hir::linked_function(&f.sig.name).is_some();
    let id = match clause.kind {
        // The function was generated for a call of a built-in one and has the location of it.
        ContractKind::Requires if linked => {
            let condition = text.trim_start_matches("requires").trim().to_string();
            traps.register_builtin_precondition(name, condition, f.sig.span)
        }
        ContractKind::Ensures if linked => {
            let condition = text.trim_start_matches("ensures").trim().to_string();
            traps.register_builtin_postcondition(name, condition, f.sig.span)
        }
        ContractKind::Requires => traps.register_precondition(name, text, clause, symbol),
        ContractKind::Ensures => {
            traps.register_postcondition(name, text, clause, f.sig.span, symbol)
        }
    };
    if is_aot {
        traps.aot_operand(id)
    } else {
        i64::from(id)
    }
}

/// The call of a clause function that `inst` makes.
fn clause_call(inst: &MirInst) -> Option<(&str, &[MirCfgArg])> {
    match inst {
        MirInst::Assign {
            rvalue: MirRvalue::Call { callee, args },
            ..
        } if callee.starts_with("$requires$") => Some((callee, args)),
        _ => None,
    }
}

/// `f` without the checks of its contracts, if these are all `requires` clauses.
pub(crate) fn without_requires(f: &MirFn) -> Option<MirFn> {
    if f.contracts.is_empty() || f.contracts.iter().any(|c| c.kind != ContractKind::Requires) {
        return None;
    }
    let mut body = f.clone();
    body.contracts.clear();
    for block in &mut body.cfg.blocks {
        block.insts.retain(|inst| {
            clause_call(inst).is_none()
                && !matches!(
                    inst,
                    MirInst::ContractCheck {
                        kind: ContractCheckKind::Requires,
                        target: None,
                        ..
                    }
                )
        });
    }
    Some(body)
}

/// Compiles `func_id`, which checks the `requires` clauses of `f` and then calls `body_id`, the
/// body that [`without_requires`] leaves.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_requires_wrapper<M: Module>(
    module: &mut M,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    func_id: FuncId,
    f: &MirFn,
    body_id: FuncId,
    meta: &ProgramMeta<'_>,
    rt_funcs: &RtFuncs,
    traps: &mut TrapTable,
    is_aot: bool,
    ptr_ty: Type,
) -> Result<(), String> {
    let ret_ty = clif_val_ty(&f.sig.return_type);
    ctx.clear();
    ctx.func.signature = module.make_signature();
    for p in &f.sig.params {
        let ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
        ctx.func.signature.params.push(AbiParam::new(ty));
    }
    ctx.func.signature.returns.push(AbiParam::new(ret_ty));

    let rt = rt_funcs.import_into(module, &mut ctx.func);
    let body = module.declare_func_in_func(body_id, &mut ctx.func);
    let mut checks = Vec::new();
    let calls = f.cfg.blocks[0].insts.iter().filter_map(clause_call);
    for (clause, (callee, args)) in f.contracts.iter().zip(calls) {
        let (id, _) = meta
            .cfg_callees
            .get(callee)
            .ok_or_else(|| format!("missing contract function '{callee}'"))?;
        let trap = register_clause_trap(f, clause, traps, is_aot);
        checks.push((module.declare_func_in_func(*id, &mut ctx.func), args, trap));
    }

    let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
    let entry = builder.create_block();
    builder.append_block_params_for_function_params(entry);
    builder.switch_to_block(entry);
    let values: Vec<Value> = builder.block_params(entry).to_vec();
    let params: HashMap<_, _> = f
        .sig
        .params
        .iter()
        .zip(&values)
        .map(|(p, value)| (p.local_id, (p, *value)))
        .collect();
    let call_site_param = f.sig.params.iter().position(|p| p.name == "$call_site");
    for (callee, args, trap) in checks {
        let mut clause_args = Vec::new();
        for arg in args {
            let MirOperand::Place(MirPlace::Local { id, .. }) = &arg.operand else {
                return Err(format!("unexpected contract argument in '{}'", f.sig.name));
            };
            let (param, value) = params[id];
            clause_args.push(if param.is_mut {
                let ty = clif_val_ty(&param.ty);
                builder.ins().load(ty, MemFlags::new(), value, 0)
            } else {
                value
            });
        }
        // A violation names the call of `f`, not one that the clause makes.
        let caller_site = (!is_aot && call_site_param.is_none()).then(|| {
            let none = builder.ins().iconst(types::I64, -1);
            let previous = builder.ins().call(rt.set_cs, &[none]);
            builder.inst_results(previous)[0]
        });
        let call = builder.ins().call(callee, &clause_args);
        let holds = builder.inst_results(call)[0];
        if let Some(site) = caller_site {
            builder.ins().call(rt.set_cs, &[site]);
        }
        if !is_aot {
            let call = builder.ins().call(rt.has_trap, &[]);
            let trapped = builder.inst_results(call)[0];
            let (stop, resume) = (builder.create_block(), builder.create_block());
            builder.set_cold_block(stop);
            builder.ins().brif(trapped, stop, &[], resume, &[]);
            builder.switch_to_block(stop);
            let zero = zero_value(&mut builder, ret_ty);
            builder.ins().return_(&[zero]);
            builder.switch_to_block(resume);
        }
        emit_native_check(&mut builder, rt.trap, ret_ty, holds, trap);
    }
    let call = builder.ins().call(body, &values);
    let result = builder.inst_results(call)[0];
    builder.ins().return_(&[result]);
    builder.seal_all_blocks();
    builder.finalize();

    if is_aot {
        attach_aot_call_site_traps(
            module,
            &mut ctx.func,
            call_site_param.map(JitCallSiteSource::Param),
            rt_funcs,
            traps,
            &f.cfg.source,
            ptr_ty,
        )?;
    } else {
        attach_jit_call_site_traps(
            module,
            &mut ctx.func,
            call_site_param.map(JitCallSiteSource::Param),
            rt_funcs,
        )?;
    }

    module.define_function(func_id, ctx).map_err(|e| {
        format!(
            "failed to compile the contract checks of '{}': {e}",
            f.sig.name
        )
    })
}
