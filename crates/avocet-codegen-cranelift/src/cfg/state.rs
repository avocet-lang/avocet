//! Lightweight, lifetime-bounded state structs for native CFG lowering.
//!
//! Instead of a single mutable god-context, lowering state is separated by lifecycle and mutability:
//! - Immutable: [`BodyConfig`], [`TrapPlan`], [`BodyRefs`], [`BodyBindings`]
//! - Localized mutable: [`FusedDotState`] (`Drop`/`Lambda`/`std.par` only),
//!   [`DescriptorTarget`] (`Pool.new`/`MapInit` only)
//! - Auxiliary: [`InstKey`] (lifetime-branded instruction identity key) and [`AsyncResumeState`]

use std::collections::{HashMap, HashSet};
use std::marker::PhantomData;

use avocet_diag::ByteSpan;
use avocet_hir::{HirInvariant, HirLambdaParam, HirStruct, MemoryLayout, Ty};
use avocet_mir::{MirCfgBody, MirExpr, MirInst, MirOperand, MirPlace, MirRvalue};
use cranelift_codegen::ir::{
    Block, FuncRef, GlobalValue, InstBuilder, MemFlags, StackSlot, StackSlotData, StackSlotKind,
    Type, Value, types,
};
use cranelift_frontend::{FunctionBuilder, Switch, Variable};

use crate::meta::ProgramMeta;
use crate::runtime_abi::{LocalRtRefs, RtFuncs};
use crate::support::cow::CowRefs;
use crate::support::ffi::ForeignRef;
use crate::support::ownership::MapDescriptorCache;
use crate::value_ops::{clif_val_ty, zero_value};

/// Lifetime-branded identity key for a [`MirInst`] inside `cfg: &'a MirCfgBody`.
///
/// The internal pointer is never dereferenced (`unsafe`-free) and is tied to `'a` so lookups
/// cannot outlive `cfg` or accidentally query a shorter-lived cloned instruction.
#[derive(Copy, Clone, Eq, PartialEq, Hash)]
pub(super) struct InstKey<'a>(*const MirInst, PhantomData<&'a MirInst>);

impl<'a> InstKey<'a> {
    #[inline]
    pub(super) fn from_ref(inst: &'a MirInst) -> Self {
        Self(std::ptr::from_ref(inst), PhantomData)
    }
}

/// The coroutine frame of an async body: the result, the resume state, then every local and
/// temporary. `Id<T>` takes two words, any other value one.
pub(super) struct AsyncFrameLayout {
    pub(super) state: i32,
    /// The offsets of the locals, then of the temporaries.
    pub(super) vars: Vec<i32>,
    pub(super) size: usize,
}

impl AsyncFrameLayout {
    pub(super) fn new(cfg: &MirCfgBody) -> Self {
        let size_of = |ty: &Ty| clif_val_ty(ty).bytes().max(8) as usize;
        let state = size_of(&cfg.return_type);
        let mut size = state + 8;
        let tys = cfg.locals.iter().map(|l| &l.ty);
        let vars = tys
            .chain(cfg.temps.iter().map(|t| &t.ty))
            .map(|ty| {
                let offset = size as i32;
                size += size_of(ty);
                offset
            })
            .collect();
        Self {
            state: state as i32,
            vars,
            size,
        }
    }

    pub(super) fn local(&self, cfg: &MirCfgBody, id: avocet_hir::LocalId) -> Option<i32> {
        let index = cfg.locals.iter().position(|local| local.id == id)?;
        Some(self.vars[index])
    }
}

// The words a spawned task starts with: its result and trap, followed by the captures.
pub(crate) fn frame_var_offset(index: u32) -> i32 {
    16 + (index as i32) * 8
}

/// Immutable per-body configuration shared across CFG lowering helpers.
#[derive(Copy, Clone)]
pub(super) struct BodyConfig<'a> {
    pub(super) cfg: &'a MirCfgBody,
    pub(super) meta: &'a ProgramMeta<'a>,
    pub(super) ptr_ty: Type,
    pub(super) ret_val_ty: Type,
    pub(super) ret_clif_ty: Type,
    pub(super) is_aot: bool,
    pub(super) polling: bool,
    pub(super) assert_owner: &'a str,
    pub(super) bounds_id: Option<u32>,
}

/// Pre-registered trap operands keyed by [`InstKey<'a>`] into `cfg: &'a MirCfgBody`.
pub(super) struct TrapPlan<'a> {
    pub(super) assert_traps: HashMap<InstKey<'a>, i64>,
    pub(super) narrow_checks: HashMap<InstKey<'a>, (i64, i64, i64)>,
    pub(super) division_checks: HashMap<InstKey<'a>, i64>,
    pub(super) arithmetic_checks: HashMap<InstKey<'a>, i64>,
    pub(super) shift_checks: HashMap<InstKey<'a>, i64>,
    pub(super) clamp_checks: HashMap<InstKey<'a>, i64>,
    pub(super) invariant_checks: HashMap<InstKey<'a>, (i64, &'a HirStruct, &'a HirInvariant)>,
}

impl<'a> TrapPlan<'a> {
    #[inline]
    pub(super) fn assert_trap(&self, inst: &'a MirInst) -> i64 {
        self.assert_traps[&InstKey::from_ref(inst)]
    }

    #[inline]
    pub(super) fn narrow(&self, inst: &'a MirInst) -> Option<(i64, i64, i64)> {
        self.narrow_checks.get(&InstKey::from_ref(inst)).copied()
    }

    #[inline]
    pub(super) fn division(&self, inst: &'a MirInst) -> Option<i64> {
        self.division_checks.get(&InstKey::from_ref(inst)).copied()
    }

    #[inline]
    pub(super) fn arithmetic(&self, inst: &'a MirInst) -> Option<i64> {
        self.arithmetic_checks
            .get(&InstKey::from_ref(inst))
            .copied()
    }

    #[inline]
    pub(super) fn shift(&self, inst: &'a MirInst) -> i64 {
        self.shift_checks
            .get(&InstKey::from_ref(inst))
            .copied()
            .unwrap_or(0)
    }

    #[inline]
    pub(super) fn clamp(&self, inst: &'a MirInst) -> i64 {
        self.clamp_checks
            .get(&InstKey::from_ref(inst))
            .copied()
            .unwrap_or(0)
    }

    #[inline]
    pub(super) fn invariant(
        &self,
        inst: &'a MirInst,
    ) -> Option<(i64, &'a HirStruct, &'a HirInvariant)> {
        self.invariant_checks.get(&InstKey::from_ref(inst)).copied()
    }
}

/// Immutable per-function Cranelift external function/data references declared in pre-pass order.
pub(super) struct BodyRefs {
    pub(super) rt: LocalRtRefs,
    pub(super) cow: CowRefs,
    pub(super) planned_drops: HashMap<String, FuncRef>,
    pub(super) callee_refs: HashMap<String, FuncRef>,
    pub(super) core_refs: HashMap<&'static str, FuncRef>,
    pub(super) c_refs: HashMap<String, ForeignRef>,
    pub(super) closure_refs: HashMap<String, (FuncRef, Option<(GlobalValue, MemoryLayout)>)>,
    pub(super) spawn_refs: HashMap<String, (FuncRef, FuncRef)>,
}

/// Async poll frame resume table bound to `cfg: &'a MirCfgBody`.
pub(super) struct AsyncResumeState<'a> {
    pub(super) frame: Value,
    pub(super) frame_layout: AsyncFrameLayout,
    pub(super) frame_vars: Vec<(Variable, Type, i32)>,
    pub(super) resume_sites: HashMap<InstKey<'a>, (i64, Block)>,
}

impl<'a> AsyncResumeState<'a> {
    #[inline]
    pub(super) fn resume_site(&self, inst: &'a MirInst) -> Option<(i64, Block)> {
        self.resume_sites.get(&InstKey::from_ref(inst)).copied()
    }
}

/// Immutable Cranelift block, variable, `ffi.addr_of`, and `mut` parameter bindings.
pub(super) struct BodyBindings<'a> {
    pub(super) blocks: Vec<Block>,
    pub(super) local_vars: HashMap<usize, (Variable, Type, Ty)>,
    pub(super) temp_vars: HashMap<usize, (Variable, Type, Ty)>,
    pub(super) ret_var: Variable,
    pub(super) addr_of_slots: HashMap<usize, StackSlot>,
    pub(super) addr_of_narrow: HashMap<usize, Ty>,
    pub(super) mut_params: Vec<(usize, Value, i32)>,
    pub(super) mut_heap_param_ids: HashSet<usize>,
    pub(super) async_state: Option<AsyncResumeState<'a>>,
}

impl<'a> BodyBindings<'a> {
    /// Creates CFG blocks, declares local/temp/return Cranelift variables, allocates `ffi.addr_of`
    /// slots, emits async poll resume dispatch when `config.polling`, and binds incoming parameters.
    pub(super) fn init(
        builder: &mut FunctionBuilder<'_>,
        config: &BodyConfig<'a>,
    ) -> Result<Self, String> {
        let cfg = config.cfg;
        let blocks: Vec<Block> = (0..cfg.blocks.len())
            .map(|_| builder.create_block())
            .collect();
        let entry = if config.polling {
            builder.create_block()
        } else {
            blocks[0]
        };
        builder.append_block_params_for_function_params(entry);

        // Declare Cranelift variables for locals, temps, and `_ret`.
        let mut next_var = 0u32;
        let mut local_vars: HashMap<usize, (Variable, Type, Ty)> = HashMap::new();
        for l in &cfg.locals {
            let v = Variable::from_u32(next_var);
            next_var += 1;
            let ct = clif_val_ty(&l.ty);
            builder.declare_var(v, ct);
            local_vars.insert(l.id.0, (v, ct, l.ty.clone()));
        }
        let mut temp_vars: HashMap<usize, (Variable, Type, Ty)> = HashMap::new();
        for t in &cfg.temps {
            let v = Variable::from_u32(next_var);
            next_var += 1;
            let ct = clif_val_ty(&t.ty);
            builder.declare_var(v, ct);
            temp_vars.insert(t.id.0, (v, ct, t.ty.clone()));
        }
        let ret_var = Variable::from_u32(next_var);
        builder.declare_var(ret_var, config.ret_val_ty);

        // Locals whose address C takes via `ffi.addr_of(mut x)` live in stack slots so foreign
        // writes through the pointer are observed by every subsequent read.
        let mut addr_of_slots: HashMap<usize, StackSlot> = HashMap::new();
        // Widened narrow locals retain their original signedness in the address operation.
        let mut addr_of_narrow: HashMap<usize, Ty> = HashMap::new();
        for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
            if let MirInst::Assign {
                rvalue: MirRvalue::Call { callee, args },
                ..
            }
            | MirInst::Eval {
                rvalue: MirRvalue::Call { callee, args },
                ..
            } = inst
                && (callee == "ffi.addr_of" || callee.starts_with("ffi.addr_of$"))
                && let Some(MirOperand::Place(MirPlace::Local { id, .. })) =
                    args.first().map(|a| &a.operand)
                && !addr_of_slots.contains_key(&id.0)
            {
                let slot = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                addr_of_slots.insert(id.0, slot);
                if let Some(ty) = callee
                    .strip_prefix("ffi.addr_of$")
                    .and_then(Ty::from_primitive_name)
                {
                    addr_of_narrow.insert(id.0, ty);
                }
            }
        }

        // Bind incoming parameters in bb0. A `mut` parameter arrives as the address of the
        // caller's slot: the body works on a copy that every `return` writes back.
        builder.switch_to_block(entry);
        let entry_params: Vec<Value> = builder.block_params(entry).to_vec();
        // `(local, base, offset)`: where a `return` stores the value of a `mut` parameter.
        let mut mut_params: Vec<(usize, Value, i32)> = Vec::new();
        let mut mut_heap_param_ids: HashSet<usize> = HashSet::new();

        let async_state = if config.polling {
            let frame = entry_params[0];
            let frame_layout = AsyncFrameLayout::new(cfg);
            let mut resume_sites = HashMap::new();
            let frame_vars: Vec<(Variable, Type, i32)> = cfg
                .locals
                .iter()
                .map(|l| &local_vars[&l.id.0])
                .chain(cfg.temps.iter().map(|t| &temp_vars[&t.id.0]))
                .zip(&frame_layout.vars)
                .map(|(&(var, ty, _), &offset)| (var, ty, offset))
                .collect();
            let state = builder
                .ins()
                .load(types::I64, MemFlags::new(), frame, frame_layout.state);
            let mut dispatch = Switch::new();
            for (index, inst) in cfg
                .blocks
                .iter()
                .flat_map(|bb| &bb.insts)
                .filter(|inst| {
                    matches!(inst, MirInst::Eval { rvalue: MirRvalue::Call { callee, .. }, .. }
                    if callee == "task.sleep_ms")
                })
                .enumerate()
            {
                let resume = builder.create_block();
                let state = index + 1;
                dispatch.set_entry(state as u128, resume);
                resume_sites.insert(InstKey::from_ref(inst), (state as i64, resume));
            }
            dispatch.emit(builder, state, blocks[0]);
            builder.switch_to_block(blocks[0]);
            let resume_state = AsyncResumeState {
                frame,
                frame_layout,
                frame_vars,
                resume_sites,
            };
            super::places::reload_frame(builder, &resume_state);
            let zero = zero_value(builder, config.ret_val_ty);
            builder.def_var(ret_var, zero);
            for p in cfg.params.iter().filter(|p| p.is_mut) {
                let offset = resume_state
                    .frame_layout
                    .local(cfg, p.local)
                    .ok_or("missing async parameter slot")?;
                mut_params.push((p.local.0, frame, offset));
                if avocet_mir::needs_rc(&p.ty) {
                    mut_heap_param_ids.insert(p.local.0);
                }
            }
            Some(resume_state)
        } else {
            for (idx, p) in cfg.params.iter().enumerate() {
                if let Some(&(var, ct, _)) = local_vars.get(&p.local.0) {
                    let value = if p.is_mut {
                        mut_params.push((p.local.0, entry_params[idx], 0));
                        if avocet_mir::needs_rc(&p.ty) {
                            mut_heap_param_ids.insert(p.local.0);
                        }
                        builder
                            .ins()
                            .load(ct, MemFlags::new(), entry_params[idx], 0)
                    } else {
                        entry_params[idx]
                    };
                    if let Some(&slot) = addr_of_slots.get(&p.local.0) {
                        builder.ins().stack_store(value, slot, 0);
                    } else {
                        builder.def_var(var, value);
                    }
                }
            }
            None
        };

        Ok(Self {
            blocks,
            local_vars,
            temp_vars,
            ret_var,
            addr_of_slots,
            addr_of_narrow,
            mut_params,
            mut_heap_param_ids,
            async_state,
        })
    }
}

/// Localized mutable state for inline `std.par` lambdas and fused `zip_map`+`reduce` dot products.
pub(super) struct FusedDotState<'a> {
    pub(super) par_lambdas_by_span: HashMap<ByteSpan, (&'a [HirLambdaParam], &'a MirExpr)>,
    pub(super) par_lambda_temps: HashMap<usize, (&'a [HirLambdaParam], &'a MirExpr)>,
    pub(super) fused_dot_temps: HashSet<usize>,
    pub(super) fused_dot_inputs: Option<(Value, Value)>,
    pub(super) fused_dot_drops: Vec<(Value, Ty)>,
}

/// Narrow mutable module handle passed only to `Pool.new` and `MirRvalue::MapInit`.
pub(super) struct DescriptorTarget<'a, M> {
    pub(super) module: &'a mut M,
    pub(super) rt_funcs: &'a RtFuncs,
    pub(super) map_descriptors: &'a mut MapDescriptorCache,
}
