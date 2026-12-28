//! Avocet MIR → `avocet` MLIR Dialect Lowering Pass (Week 27, RFC-0003 §2–3).
//!
//! Lowers a verified [`MirProgram`] into an SSA-valid [`MlirModule`] combining standard MLIR
//! dialects (`func`, `arith`, `cf`) with the dedicated `avocet` dialect (`avocet.dup`,
//! `avocet.drop`, `avocet.drop_reuse`, `avocet.alloc_at`, `avocet.promote_atomic`,
//! `avocet.assume`, `avocet.assert`, `avocet.par_map`, `avocet.par_reduce`,
//! `avocet.task.scope`, `avocet.task.spawn`).
//!
//! ## SSA Dominance Strategy
//!
//! Locals and temporaries that are assigned more than once or read across basic-block
//! boundaries (e.g. `mut` parameters, loop accumulators, `if`/`match` merge values, `_ret`)
//! receive entry-block `avocet.alloca` slots (`!avocet.ptr`) in `bb0`, guaranteeing strict
//! MLIR SSA dominance across arbitrary CFGs without requiring manual phi-node insertion at
//! the high-level `avocet` dialect stage. Read-only parameters and single-block temporaries
//! use direct SSA values.

use std::collections::{HashMap, HashSet};

use avocet_diag::ByteSpan;
use avocet_hir::{FnSig, HirLambdaParam, Ty, ValueLayouts};
use avocet_mir::{
    BlockId, ContractCheckKind, MirBlock, MirCallee, MirCfgBody, MirExpr, MirExprKind, MirInst,
    MirOperand, MirPlace, MirProgram, MirRvalue, MirStmt, MirTerminator, ParamOwnership,
};
use avocet_parser::{AssignOp, BinaryOp, UnaryOp};

use crate::dialect::{
    MlirAttr, MlirBlock, MlirFunc, MlirModule, MlirOp, MlirParam, MlirTerminator, MlirType,
    MlirValue,
};
use crate::hot_opt::INLINE_HINT_ATTR;

#[cfg(test)]
mod baseline;
mod checked_ops;
mod coerce;
mod consts;
mod contracts;
mod descriptors;
mod ffi;
mod layout;
#[path = "native_par.rs"]
mod native_par;
mod par_kernel;
mod places;
mod promote;
mod py;
mod runtime_calls;
mod rvalues;
mod slots;

pub(crate) use consts::inline_program_consts;
use consts::{collect_local_wasm_consts, inline_cfg_consts, literal_word, program_consts};
pub use descriptors::{LlvmMapDescriptorSummary, llvm_map_descriptor_summary};
pub(crate) use descriptors::{pool_elem_supported, release_layout};
pub(crate) use ffi::CRecordBox;
use layout::{int_signed, int_width};
use par_kernel::collect_par_lambdas_in_block;
use promote::lower_promote_fn_spec;
use slots::{
    collect_operand_slot_uses, collect_rvalue_slot_uses, direct_list_params, place_root_slot,
};

/// Options controlling MIR → `avocet` MLIR lowering.
#[derive(Clone, Debug)]
pub struct MlirLowerOptions {
    pub module_name: String,
    pub include_tests: bool,
}

impl Default for MlirLowerOptions {
    fn default() -> Self {
        Self {
            module_name: "avocet_module".to_string(),
            include_tests: false,
        }
    }
}

/// Lowers an Avocet [`MirProgram`] into an [`MlirModule`] in the `avocet` MLIR dialect.
pub fn lower_mir_to_mlir(program: &MirProgram, options: &MlirLowerOptions) -> MlirModule {
    lower_mir(program, options, false, false)
}

pub(crate) fn lower_mir_for_wasm(program: &MirProgram, options: &MlirLowerOptions) -> MlirModule {
    lower_mir(program, options, true, false)
}

/// [`lower_mir_to_mlir`] for an executable Release build (Week 93): a `mut` parameter
/// takes the address of the caller's 8-byte slot, as Cranelift's `mut` ABI does, so the callee's
/// writes reach the caller (except [`DirectListParams`]); and the operations on a `T?`, `Result` or
/// tuple box carry the layout its release needs (see [`release_layout`]).
///
/// `imports` are the functions of other modules the program calls (Week 94), by their call
/// spelling `module.fn`: each becomes a body-less function, so the calls are `func.call`s.
pub(crate) fn lower_mir_for_native_release(
    program: &MirProgram,
    options: &MlirLowerOptions,
    imports: &[(String, &avocet_mir::MirCfgBody)],
) -> MlirModule {
    let mut externs = Vec::new();
    for (spelling, cfg) in imports {
        // Only the signature of another module's function is needed here.
        let mut signature = (*cfg).clone();
        signature.blocks.clear();
        signature.locals.clear();
        signature.temps.clear();
        signature.name = spelling.clone();
        externs.push(signature);
    }
    let mut module = lower_mir_with_externs(program, options, false, true, &externs);
    for func in &mut module.functions {
        if externs.iter().any(|e| e.name == func.name) {
            func.blocks.clear();
        }
    }
    module
}

/// Enum definitions by the name types use for them (`Msg`, `ui.Node`).
pub(crate) type EnumDefs = HashMap<String, avocet_hir::HirEnum>;

/// C prototypes by their call spelling (`c:device.h.dev_listen`).
/// C functions by their call spelling (`c:device.h.dev_listen`), each with its import's module
/// and `c_layout` structs.
type ForeignSigs = HashMap<
    String,
    (
        avocet_ffi::CFnSig,
        std::sync::Arc<(String, Vec<avocet_ffi::CStruct>)>,
    ),
>;

/// What a write to a heap field does with the value the field held (Week 97).
#[derive(Clone, Copy)]
enum Displaced {
    /// Not known: LLVM does not lower the write.
    Unknown,
    /// The field takes an owned reference and releases the displaced value (a MIR assignment).
    Release,
    /// The field gets back the value `make_unique` made of it, which already took over
    /// the displaced reference.
    Kept,
}

/// The tag and payload types of an enum variant, and the type of the enum that holds it.
type EnumVariantPayloads = (usize, Vec<Ty>, Ty);

/// The capture types of a closure and the attributes of its `ClosureEnvV1`.
type ClosureEnvAttrs = (Vec<Ty>, Vec<(String, MlirAttr)>);

/// The `mut [i64]` parameters, by function name and position, that receive the list itself
/// instead of the address of the caller's variable: the function never stores another list in
/// them. The caller made the list unique, so element writes stay in the list it holds.
type DirectListParams = HashSet<(String, usize)>;

fn lower_mir(
    program: &MirProgram,
    options: &MlirLowerOptions,
    wasm: bool,
    native_release: bool,
) -> MlirModule {
    lower_mir_with_externs(program, options, wasm, native_release, &[])
}

fn lower_mir_with_externs(
    program: &MirProgram,
    options: &MlirLowerOptions,
    wasm: bool,
    native_release: bool,
    externs: &[avocet_mir::MirCfgBody],
) -> MlirModule {
    let (const_values, const_literals) = if wasm || native_release {
        program_consts(program)
    } else {
        Default::default()
    };
    let all_structs: Vec<_> = program
        .structs
        .iter()
        .chain(program.imported_structs.iter())
        .cloned()
        .collect();
    let value_layouts = ValueLayouts::new(&all_structs);
    let enum_defs: EnumDefs = program
        .enums
        .iter()
        .chain(program.imported_enums.iter())
        .map(|e| (e.name.clone(), e.clone()))
        .collect();
    // Index known function return types for typed `func.call` emission.
    let mut fn_ret_tys: HashMap<String, Option<MlirType>> = HashMap::new();
    let mut fn_ret_avo_tys: HashMap<String, Ty> = HashMap::new();
    for f in &program.functions {
        fn_ret_tys.insert(f.cfg.name.clone(), ty_to_mlir_ret(&f.cfg.return_type));
        fn_ret_avo_tys.insert(f.cfg.name.clone(), f.cfg.return_type.clone());
    }
    for imp in &program.impls {
        for m in &imp.methods {
            let ret = ty_to_mlir_ret(&m.cfg.return_type);
            fn_ret_tys.insert(m.cfg.name.clone(), ret);
            fn_ret_avo_tys.insert(m.cfg.name.clone(), m.cfg.return_type.clone());
        }
    }
    for cfg in externs {
        fn_ret_tys.insert(cfg.name.clone(), ty_to_mlir_ret(&cfg.return_type));
        fn_ret_avo_tys.insert(cfg.name.clone(), cfg.return_type.clone());
    }

    // Struct field types, so `avocet.field_get` results carry the real scalar type.
    let struct_fields: StructFieldTys = program
        .structs
        .iter()
        .chain(program.imported_structs.iter())
        .map(|s| {
            let fields = s
                .fields
                .iter()
                .map(|f| (f.name.clone(), f.ty.clone()))
                .collect();
            (s.name.clone(), fields)
        })
        .collect();

    // C functions by their call spelling (`c:device.h.dev_listen`), for native LLVM (Week 95).
    let foreign: ForeignSigs = program
        .imports
        .iter()
        .filter_map(|import| import.foreign.as_ref())
        .flat_map(|foreign| {
            let structs = std::sync::Arc::new((foreign.module.clone(), foreign.structs.clone()));
            foreign.functions.iter().map(move |sig| {
                (
                    format!("{}.{}", foreign.module, sig.name),
                    (sig.clone(), structs.clone()),
                )
            })
        })
        .collect();

    let direct_lists = if native_release {
        let bodies: Vec<&MirCfgBody> = program
            .functions
            .iter()
            .map(|f| &f.cfg)
            .chain(
                program
                    .impls
                    .iter()
                    .flat_map(|imp| imp.methods.iter().map(|m| &m.cfg)),
            )
            .collect();
        direct_list_params(&bodies)
    } else {
        DirectListParams::new()
    };

    let mut functions = Vec::new();

    for f in &program.functions {
        // Inspection keeps templates; executable WASM only emits MIR specializations.
        if wasm && !f.sig.generic_params.is_empty() {
            continue;
        }
        functions.push(lower_cfg_body(
            &f.cfg,
            Some(&f.body),
            &fn_ret_tys,
            &fn_ret_avo_tys,
            &struct_fields,
            &value_layouts,
            &enum_defs,
            false,
            wasm,
            native_release,
            f.sig.is_async,
            &direct_lists,
            &foreign,
            &const_literals,
            &const_values,
        ));
        mark_inline_hint(functions.last_mut(), &f.sig);
    }

    for imp in &program.impls {
        if wasm && !imp.generic_params.is_empty() {
            continue;
        }
        for m in &imp.methods {
            if wasm && !m.sig.generic_params.is_empty() {
                continue;
            }
            functions.push(lower_cfg_body(
                &m.cfg,
                Some(&m.body),
                &fn_ret_tys,
                &fn_ret_avo_tys,
                &struct_fields,
                &value_layouts,
                &enum_defs,
                false,
                wasm,
                native_release,
                m.sig.is_async,
                &direct_lists,
                &foreign,
                &const_literals,
                &const_values,
            ));
            mark_inline_hint(functions.last_mut(), &m.sig);
        }
    }

    if options.include_tests {
        for t in &program.tests {
            functions.push(lower_cfg_body(
                &t.cfg,
                Some(&t.body),
                &fn_ret_tys,
                &fn_ret_avo_tys,
                &struct_fields,
                &value_layouts,
                &enum_defs,
                true,
                wasm,
                native_release,
                false,
                &direct_lists,
                &foreign,
                &const_literals,
                &const_values,
            ));
        }
    }

    for cfg in externs {
        functions.push(lower_cfg_body(
            cfg,
            None,
            &fn_ret_tys,
            &fn_ret_avo_tys,
            &struct_fields,
            &value_layouts,
            &enum_defs,
            false,
            wasm,
            native_release,
            false,
            &direct_lists,
            &foreign,
            &const_literals,
            &const_values,
        ));
    }

    // Emit compiler-generated atomic RC object-tree promotion helpers from Week 26.
    for spec in &program.promote_fns {
        functions.push(lower_promote_fn_spec(&value_layouts, spec));
    }

    MlirModule {
        name: options.module_name.clone(),
        functions,
    }
}

/// Maps an Avocet HIR/MIR [`Ty`] to its corresponding MLIR value [`MlirType`].
pub fn ty_to_mlir(ty: &Ty) -> MlirType {
    match ty {
        Ty::Bool => MlirType::I1,
        Ty::I8 | Ty::U8 => MlirType::I8,
        Ty::I16 | Ty::U16 => MlirType::I16,
        Ty::I32 | Ty::U32 => MlirType::I32,
        Ty::I64 | Ty::U64 => MlirType::I64,
        Ty::F32 => MlirType::F32,
        Ty::F64 => MlirType::F64,
        Ty::Str => MlirType::AvocetStr,
        Ty::List(inner) => {
            let elem = ty_to_mlir(inner);
            if elem.is_valid_memref_elem() {
                MlirType::TensorDyn(Box::new(elem))
            } else {
                MlirType::AvocetList
            }
        }
        Ty::Named { name, .. } if name == "TaskHandle" => MlirType::AvocetTaskHandle,
        Ty::Named { name, .. } if name == "std.arena.Id" => MlirType::I128,
        Ty::Optional(inner) if matches!(inner.as_ref(), Ty::Named { name, .. } if name == "std.arena.Id") => {
            MlirType::I128
        }
        Ty::Named { name, .. } if name == "std.time.Duration" || name == "std.time.Instant" => {
            MlirType::I64
        }
        // An `ffi.Callback` is a handle word, not a Perceus value (Week 95).
        Ty::Named { name, .. } if name == avocet_ffi::FFI_CALLBACK => MlirType::I64,
        Ty::Unit | Ty::Error => MlirType::I64,
        _ => MlirType::AvocetObj,
    }
}

fn ty_to_mlir_ret(ty: &Ty) -> Option<MlirType> {
    match ty {
        Ty::Unit => None,
        other => Some(ty_to_mlir(other)),
    }
}

/// Struct name -> field name -> field type.
/// Field names and types of each record, in declaration (layout) order.
type StructFieldTys = HashMap<String, Vec<(String, Ty)>>;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
enum SlotKey {
    Local(usize),
    Temp(usize),
    ReturnSlot,
}

// Five word-aligned outputs: scalar key, string bytes, string length, value, found.
pub(crate) const MAP_CURSOR_BYTES: usize = avocet_rt::AVOCET_MAP_ITER_STATE_BYTES + 5 * 8;

struct FnLowerer<'a> {
    wasm: bool,
    const_literals: &'a [(String, ByteSpan, MirOperand)],
    wasm_named_receivers: HashMap<String, avocet_hir::LocalId>,
    fn_ret_tys: &'a HashMap<String, Option<MlirType>>,
    fn_ret_avo_tys: &'a HashMap<String, Ty>,
    struct_fields: &'a StructFieldTys,
    value_layouts: &'a ValueLayouts<'a>,
    enum_defs: &'a EnumDefs,
    /// Avocet-level types of locals and temps (for struct field projections).
    avo_tys: HashMap<SlotKey, Ty>,
    next_ssa: usize,
    /// Value types for locals and temps.
    local_tys: HashMap<usize, MlirType>,
    temp_tys: HashMap<usize, MlirType>,
    return_ty: Option<MlirType>,
    /// Variables stored in entry-block `avocet.alloca` slots for guaranteed SSA dominance.
    slotted: HashMap<SlotKey, (MlirValue, MlirType)>,
    /// Direct SSA bindings for immutable params & single-block temps.
    direct_ssa: HashMap<SlotKey, (MlirValue, MlirType)>,
    /// Lookup from local variable name -> LocalId index for the target of an invariant check.
    name_to_local: HashMap<String, usize>,
    /// Queued `std.par.*` lambda bodies extracted in source order from the structured `MirBlock`.
    par_lambdas: HashMap<ByteSpan, (Vec<HirLambdaParam>, MirExpr)>,
    native_par: native_par::NativePar,
    /// Extra dispatch blocks synthesized for multi-arm `SwitchMatch`.
    extra_blocks: Vec<MlirBlock>,
    /// Kernel constructs of the current `std.par` lambda that have no scalar MLIR lowering yet.
    par_unsupported: Vec<String>,
    /// The record whose struct `invariant` is being lowered: there, local `i` of the condition
    /// names field `i` (Week 97).
    invariant_record: Option<(MlirValue, Ty)>,
    /// Within the right operand of an invariant's `and`/`or`: the `i1` that holds when that
    /// operand is evaluated. See [`FnLowerer::guard_invariant_operands`].
    invariant_guard: Option<MlirValue>,
    /// The Avocet return type, for `result.field` in an `ensures` condition.
    return_avo_ty: Ty,
    /// See [`lower_mir_for_native_release`].
    native_release: bool,
    /// The private key-list operands have no list storage in native LLVM.
    map_cursors: std::collections::BTreeMap<usize, MlirValue>,
    /// Address-exposed locals must remain in memory across foreign calls.
    addr_of_locals: HashSet<usize>,
    /// `mut` parameters whose values are reference-counted; overwriting one in `MirInst::Assign`
    /// or `MirInst::CompoundAssign` displaces the caller's previous value, which must be dropped
    /// after the store (matching Cranelift's `mut_heap_param_ids`).
    mut_heap_params: HashSet<usize>,
    direct_lists: &'a DirectListParams,
    /// The C functions the program calls, by call spelling (Week 95).
    foreign: ForeignSigs,
}

impl<'a> FnLowerer<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        cfg: &'a MirCfgBody,
        body: Option<&MirBlock>,
        fn_ret_tys: &'a HashMap<String, Option<MlirType>>,
        fn_ret_avo_tys: &'a HashMap<String, Ty>,
        struct_fields: &'a StructFieldTys,
        value_layouts: &'a ValueLayouts<'a>,
        enum_defs: &'a EnumDefs,
        wasm: bool,
        native_release: bool,
        is_async: bool,
        direct_lists: &'a DirectListParams,
        const_literals: &'a [(String, ByteSpan, MirOperand)],
    ) -> Self {
        let mut local_tys = HashMap::new();
        let mut avo_tys = HashMap::new();
        let mut name_to_local = HashMap::new();
        for p in &cfg.params {
            avo_tys.insert(SlotKey::Local(p.local.0), p.ty.clone());
            local_tys.insert(p.local.0, ty_to_mlir(&p.ty));
            name_to_local.insert(p.name.clone(), p.local.0);
        }
        for l in &cfg.locals {
            avo_tys.insert(SlotKey::Local(l.id.0), l.ty.clone());
            local_tys.insert(l.id.0, ty_to_mlir(&l.ty));
            name_to_local.insert(l.name.clone(), l.id.0);
        }
        let mut temp_tys = HashMap::new();
        for t in &cfg.temps {
            avo_tys.insert(SlotKey::Temp(t.id.0), t.ty.clone());
            temp_tys.insert(t.id.0, ty_to_mlir(&t.ty));
        }

        // A spelling such as `xs.push` can survive CFG lowering without a receiver operand.
        // A CFG name identifies one local. Explicit receiver operands carry a LocalId.
        let wasm_named_receivers = cfg.locals.iter().map(|l| (l.name.clone(), l.id)).collect();

        // Determine which locals/temps/ReturnSlot need entry-block `alloca` slots:
        // Any variable written > 1 time, written in a non-entry block (`bb_idx > 0`),
        // or mutable param gets an entry-block slot so every load/store strictly dominates!
        let mut write_counts: HashMap<SlotKey, usize> = HashMap::new();
        let mut written_outside_entry: HashSet<SlotKey> = HashSet::new();
        let mut used_blocks: HashMap<SlotKey, HashSet<usize>> = HashMap::new();
        let mut def_block: HashMap<SlotKey, usize> = HashMap::new();
        let mut reuse_token_temps: HashSet<usize> = HashSet::new();
        let mut addr_of_locals = HashSet::new();

        for (bb_idx, bb) in cfg.blocks.iter().enumerate() {
            for inst in &bb.insts {
                if native_release
                    && !is_async
                    && let MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } = inst
                    && let MirRvalue::Call { callee, args } = rvalue
                    && (callee == "ffi.addr_of" || callee.starts_with("ffi.addr_of$"))
                    && let [arg] = args.as_slice()
                    && let MirOperand::Place(MirPlace::Local { id, .. }) = &arg.operand
                    && let Some(ty) = callee
                        .strip_prefix("ffi.addr_of$")
                        .and_then(Ty::from_primitive_name)
                        .or_else(|| avo_tys.get(&SlotKey::Local(id.0)).cloned())
                    && (matches!(
                        ty,
                        Ty::I8
                            | Ty::I16
                            | Ty::I32
                            | Ty::U8
                            | Ty::U16
                            | Ty::U32
                            | Ty::I64
                            | Ty::U64
                            | Ty::Bool
                            | Ty::Unit
                            | Ty::F32
                            | Ty::F64
                    ) || matches!(&ty, Ty::Optional(inner) if inner.named_type_name() == Some(avocet_ffi::FFI_PTR))
                        || matches!(
                            ty.named_type_name(),
                            Some(
                                avocet_ffi::FFI_PTR
                                    | avocet_ffi::FFI_CALLBACK
                                    | avocet_ffi::FFI_VIEW
                                    | avocet_ffi::FFI_PIN_GUARD
                                    | "std.time.Duration"
                                    | "std.time.Instant"
                                    | "TaskScope"
                                    | "TaskHandle"
                            )
                        ))
                {
                    addr_of_locals.insert(id.0);
                    avo_tys.insert(SlotKey::Local(id.0), ty.clone());
                    *write_counts.entry(SlotKey::Local(id.0)).or_insert(0) += 2;
                    if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32 | Ty::U8 | Ty::U16 | Ty::U32) {
                        local_tys.insert(id.0, MlirType::I64);
                    }
                }
                if let MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } = inst
                    && let MirRvalue::Call { callee, args } = rvalue
                    && let Some((receiver, method, _)) =
                        Self::wasm_method(&wasm_named_receivers, callee, args)
                    && matches!(
                        method,
                        "push" | "insert" | "__pop" | "__remove" | "remove" | "clear" | "set"
                    )
                    && let Some(key) = place_root_slot(&receiver)
                {
                    *write_counts.entry(key).or_insert(0) += 2;
                    used_blocks.entry(key).or_default().insert(bb_idx);
                }
                if (wasm || native_release)
                    && let MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } = inst
                    && let MirRvalue::Call { callee, args } = rvalue
                {
                    for (i, arg) in args.iter().enumerate() {
                        if arg.pass_by_mut
                            && let MirOperand::Place(place) = &arg.operand
                            && let Some(key) = place_root_slot(place)
                            && !direct_lists.contains(&(callee.clone(), i))
                        {
                            *write_counts.entry(key).or_insert(0) += 2;
                            used_blocks.entry(key).or_default().insert(bb_idx);
                        }
                    }
                }
                match inst {
                    MirInst::Assign { place, rvalue, .. } => {
                        if let Some(k) = place_root_slot(place) {
                            *write_counts.entry(k).or_insert(0) += 1;
                            def_block.entry(k).or_insert(bb_idx);
                            if bb_idx > 0 {
                                written_outside_entry.insert(k);
                            }
                            if matches!(rvalue, MirRvalue::DropReuse { .. })
                                && let SlotKey::Temp(tid) = k
                            {
                                reuse_token_temps.insert(tid);
                            }
                        }
                        collect_rvalue_slot_uses(rvalue, bb_idx, &mut used_blocks);
                    }
                    MirInst::CompoundAssign { place, operand, .. } => {
                        if let Some(k) = place_root_slot(place) {
                            *write_counts.entry(k).or_insert(0) += 2;
                            written_outside_entry.insert(k);
                            used_blocks.entry(k).or_default().insert(bb_idx);
                        }
                        collect_operand_slot_uses(operand, bb_idx, &mut used_blocks);
                    }
                    MirInst::ListMove {
                        dst,
                        dst_index,
                        src,
                        src_index,
                        ..
                    } => {
                        for place in [dst, src] {
                            if let Some(k) = place_root_slot(place) {
                                used_blocks.entry(k).or_default().insert(bb_idx);
                                *write_counts.entry(k).or_insert(0) += usize::from(place == dst);
                            }
                        }
                        collect_operand_slot_uses(dst_index, bb_idx, &mut used_blocks);
                        collect_operand_slot_uses(src_index, bb_idx, &mut used_blocks);
                    }
                    // Copy-on-write may store a copy back into the place it reads.
                    MirInst::MakeUnique { place, .. } => {
                        if let Some(k) = place_root_slot(place) {
                            *write_counts.entry(k).or_insert(0) += 2;
                            written_outside_entry.insert(k);
                            used_blocks.entry(k).or_default().insert(bb_idx);
                        }
                    }
                    MirInst::Eval { rvalue, .. } => {
                        collect_rvalue_slot_uses(rvalue, bb_idx, &mut used_blocks);
                    }
                    MirInst::Dup { place, .. }
                    | MirInst::Drop { place, .. }
                    | MirInst::PromoteAtomic { place, .. }
                    | MirInst::FfiPin { place, .. }
                    | MirInst::FfiUnpin { place, .. } => {
                        if let Some(k) = place_root_slot(place) {
                            used_blocks.entry(k).or_default().insert(bb_idx);
                        }
                    }
                    MirInst::StorageLive { .. }
                    | MirInst::StorageDead { .. }
                    | MirInst::ContractCheck { .. }
                    | MirInst::DeferCleanup { .. } => {}
                }
            }
            match &bb.terminator {
                MirTerminator::SwitchBool { cond: op, .. }
                | MirTerminator::SwitchTry { scrutinee: op, .. }
                | MirTerminator::SwitchReuse { token: op, .. }
                | MirTerminator::SwitchMatch { scrutinee: op, .. }
                | MirTerminator::Return { value: Some(op) } => {
                    collect_operand_slot_uses(op, bb_idx, &mut used_blocks);
                }
                _ => {}
            }
        }

        // Reuse token temporaries always have MLIR type `!avocet.token`.
        for tid in reuse_token_temps {
            temp_tys.insert(tid, MlirType::AvocetReuseToken);
        }

        let mut needs_slot: HashSet<SlotKey> = HashSet::new();
        for p in &cfg.params {
            let k = SlotKey::Local(p.local.0);
            if p.is_mut
                || write_counts.get(&k).copied().unwrap_or(0) > 0
                || written_outside_entry.contains(&k)
            {
                needs_slot.insert(k);
            }
        }
        for (&k, &count) in &write_counts {
            let crosses_blocks = def_block.get(&k).is_some_and(|&db| {
                used_blocks
                    .get(&k)
                    .is_some_and(|ub| ub.iter().any(|&b| b != db))
            });
            let non_entry_local =
                written_outside_entry.contains(&k) && !matches!(k, SlotKey::Temp(_));
            if count > 1 || crosses_blocks || non_entry_local {
                needs_slot.insert(k);
            }
        }
        // Any variable read in a block where it wasn't defined in bb0 also gets a slot.
        for (&k, ub) in &used_blocks {
            if !def_block.contains_key(&k)
                && !cfg.params.iter().any(|p| SlotKey::Local(p.local.0) == k)
                && !ub.is_empty()
            {
                needs_slot.insert(k);
            }
        }

        // In native async functions every local, temp, and return slot lives directly inside
        // the coroutine frame so suspension points (`task.sleep_ms`) need no spill/reload.
        if native_release && is_async {
            for p in &cfg.params {
                needs_slot.insert(SlotKey::Local(p.local.0));
            }
            for l in &cfg.locals {
                needs_slot.insert(SlotKey::Local(l.id.0));
            }
            for t in &cfg.temps {
                needs_slot.insert(SlotKey::Temp(t.id.0));
            }
            needs_slot.insert(SlotKey::ReturnSlot);
        }

        let mut par_lambdas = HashMap::new();
        if let Some(mir_body) = body {
            collect_par_lambdas_in_block(mir_body, &mut par_lambdas);
        }

        let mut_heap_params = cfg
            .params
            .iter()
            .filter(|p| p.is_mut && avocet_mir::needs_rc(&p.ty))
            .map(|p| p.local.0)
            .collect();
        let return_ty = ty_to_mlir_ret(&cfg.return_type);
        let native_par = if native_release {
            native_par::NativePar::new(cfg, &par_lambdas)
        } else {
            native_par::NativePar::default()
        };
        let map_cursors: std::collections::BTreeMap<_, _> = if native_release {
            cfg.blocks
                .iter()
                .flat_map(|bb| &bb.insts)
                .filter_map(|inst| match inst {
                    MirInst::Assign {
                        place: MirPlace::Temp(id),
                        rvalue: MirRvalue::Call { callee, .. },
                        ..
                    } if callee == ".__map_for_keys" => {
                        Some((id.0, MlirValue(format!("map_cursor_{}", id.0))))
                    }
                    _ => None,
                })
                .collect()
        } else {
            Default::default()
        };
        needs_slot.retain(|key| !matches!(key, SlotKey::Temp(id) if map_cursors.contains_key(id)));
        let mut lowerer = Self {
            wasm,
            const_literals,
            wasm_named_receivers,
            fn_ret_tys,
            fn_ret_avo_tys,
            struct_fields,
            value_layouts,
            enum_defs,
            avo_tys,
            next_ssa: 0,
            local_tys,
            temp_tys,
            return_ty,
            slotted: HashMap::new(),
            direct_ssa: HashMap::new(),
            name_to_local,
            par_lambdas,
            native_par,
            extra_blocks: Vec::new(),
            par_unsupported: Vec::new(),
            invariant_record: None,
            invariant_guard: None,
            return_avo_ty: cfg.return_type.clone(),
            native_release,
            map_cursors,
            addr_of_locals,
            mut_heap_params,
            direct_lists,
            foreign: ForeignSigs::new(),
        };

        // Pre-reserve slot keys (actual `avocet.alloca` ops are emitted in `bb0` prologue).
        for k in needs_slot {
            let ty = lowerer.slot_ty(k);
            let slot_name = match k {
                SlotKey::Local(id) => format!("slot_l{id}"),
                SlotKey::Temp(id) => format!("slot_t{id}"),
                SlotKey::ReturnSlot => "slot_ret".to_string(),
            };
            lowerer.slotted.insert(k, (MlirValue(slot_name), ty));
        }

        lowerer
    }

    /// The FFI calls native LLVM emits, as Cranelift's native path does (Week 95):
    fn fresh_val(&mut self) -> MlirValue {
        let id = self.next_ssa;
        self.next_ssa += 1;
        MlirValue(format!("{id}"))
    }

    fn slot_ty(&self, k: SlotKey) -> MlirType {
        match k {
            SlotKey::Local(id) => self.local_tys.get(&id).cloned().unwrap_or(MlirType::I64),
            SlotKey::Temp(id) => self.temp_tys.get(&id).cloned().unwrap_or(MlirType::I64),
            SlotKey::ReturnSlot => self.return_ty.clone().unwrap_or(MlirType::I64),
        }
    }

    fn emit_default_value(&mut self, ty: &MlirType, ops: &mut Vec<MlirOp>) -> MlirValue {
        let res = self.fresh_val();
        match ty {
            MlirType::I1 => ops.push(MlirOp::ConstBool {
                result: res.clone(),
                value: false,
            }),
            MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::I64 | MlirType::Index => {
                ops.push(MlirOp::ConstInt {
                    result: res.clone(),
                    value: 0,
                    ty: ty.clone(),
                });
            }
            MlirType::F32 | MlirType::F64 => ops.push(MlirOp::ConstFloat {
                result: res.clone(),
                raw: "0.0".to_string(),
                ty: ty.clone(),
            }),
            other => ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.zero".to_string(),
                result: Some((res.clone(), other.clone())),
                operands: Vec::new(),
                attrs: Vec::new(),
            }),
        }
        res
    }
}

#[allow(clippy::too_many_arguments)]
/// Carries an `@inline` declaration (RFC-0020) to `hot_opt`, which turns it into
/// `llvm.inlinehint` unless its own heuristics already chose `llvm.alwaysinline`.
fn mark_inline_hint(func: Option<&mut MlirFunc>, sig: &FnSig) {
    if let Some(func) = func
        && sig.inline_hint
    {
        func.attrs
            .push((INLINE_HINT_ATTR.to_string(), MlirAttr::Bool(true)));
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_cfg_body(
    cfg: &MirCfgBody,
    body: Option<&MirBlock>,
    fn_ret_tys: &HashMap<String, Option<MlirType>>,
    fn_ret_avo_tys: &HashMap<String, Ty>,
    struct_fields: &StructFieldTys,
    value_layouts: &ValueLayouts<'_>,
    enum_defs: &EnumDefs,
    is_private: bool,
    wasm: bool,
    native_release: bool,
    is_async: bool,
    direct_lists: &DirectListParams,
    foreign: &ForeignSigs,
    const_literals: &[(String, ByteSpan, MirOperand)],
    const_values: &HashMap<String, avocet_hir::const_eval::ConstVal>,
) -> MlirFunc {
    let mut scoped_consts = Vec::new();
    let active_consts = if wasm && let Some(body) = body {
        scoped_consts.extend_from_slice(const_literals);
        collect_local_wasm_consts(body, const_values, &mut scoped_consts);
        scoped_consts.as_slice()
    } else {
        const_literals
    };
    // Constants become literals first, as in the native backends, so that whatever reads an
    // operand's type or sign sees the literal's.
    let mut inlined;
    let cfg = if wasm && !active_consts.is_empty() {
        inlined = cfg.clone();
        inline_cfg_consts(&mut inlined, active_consts);
        &inlined
    } else {
        cfg
    };
    let mut lowerer = FnLowerer::new(
        cfg,
        body,
        fn_ret_tys,
        fn_ret_avo_tys,
        struct_fields,
        value_layouts,
        enum_defs,
        wasm,
        native_release,
        is_async,
        direct_lists,
        active_consts,
    );
    lowerer.foreign = foreign.clone();
    // A `mut` parameter passed by slot address already is the slot.
    let by_slot_param = |idx: usize, p: &avocet_mir::MirCfgParam| {
        p.ownership == ParamOwnership::MutRef
            && (wasm || native_release && !direct_lists.contains(&(cfg.name.clone(), idx)))
    };

    // Build MLIR function parameters carrying MVS ownership & `noalias` attributes.
    let mut params = Vec::with_capacity(cfg.params.len());
    for (idx, p) in cfg.params.iter().enumerate() {
        let arg_val = MlirValue(format!("arg{idx}"));
        let mlir_ty = ty_to_mlir(&p.ty);
        let ownership_str = match p.ownership {
            ParamOwnership::Borrowed => "borrowed",
            ParamOwnership::Owned => "owned",
            ParamOwnership::MutRef => "mut",
        };
        let mut attrs = vec![
            ("avocet.name".to_string(), MlirAttr::Str(p.name.clone())),
            (
                "avocet.ownership".to_string(),
                MlirAttr::Str(ownership_str.to_string()),
            ),
        ];
        if p.ownership == ParamOwnership::MutRef {
            attrs.push(("avocet.noalias".to_string(), MlirAttr::Bool(true)));
        }
        if wasm && p.ownership == ParamOwnership::Owned && avocet_mir::needs_rc(&p.ty) {
            attrs.push(("wasm.owned_ref".into(), MlirAttr::Bool(true)));
        }
        let key = SlotKey::Local(p.local.0);
        let by_ref = by_slot_param(idx, p);
        params.push(MlirParam {
            value: arg_val.clone(),
            ty: if by_ref {
                MlirType::AvocetPtr
            } else {
                mlir_ty.clone()
            },
            attrs,
        });
        if by_ref {
            lowerer.slotted.insert(key, (arg_val, mlir_ty));
        } else if !lowerer.slotted.contains_key(&key) {
            lowerer.direct_ssa.insert(key, (arg_val, mlir_ty));
        }
    }

    // Check if any block branches back to `bb0` (if so, prepend a tiny entry trampoline).
    let bb0_has_preds = cfg.blocks.iter().any(|bb| {
        bb.terminator
            .successors()
            .into_iter()
            .any(|succ| succ == BlockId(0))
    });

    // Entry prologue: emit deterministic `avocet.alloca` slots and store slotted parameters.
    let mut entry_prologue: Vec<MlirOp> = Vec::new();
    let mut sorted_slots: Vec<(SlotKey, MlirValue, MlirType)> = lowerer
        .slotted
        .iter()
        .map(|(&k, (v, ty))| (k, v.clone(), ty.clone()))
        .collect();
    sorted_slots.sort_by_key(|(k, _, _)| match *k {
        SlotKey::Local(id) => (0u8, id),
        SlotKey::Temp(id) => (1u8, id),
        SlotKey::ReturnSlot => (2u8, 0),
    });
    let async_poll_frame = native_release && is_async;
    let async_state_offset: i64 = if matches!(lowerer.return_ty, Some(MlirType::I128)) {
        16
    } else {
        8
    };
    let mut async_next_offset: i64 = async_state_offset + 8;
    let mut async_param_offsets: Vec<(usize, i64)> = Vec::new();
    for (k, slot_val, ty) in sorted_slots {
        if cfg
            .params
            .iter()
            .enumerate()
            .any(|(idx, p)| SlotKey::Local(p.local.0) == k && by_slot_param(idx, p))
        {
            continue;
        }
        let name = match k {
            SlotKey::Local(id) => cfg
                .locals
                .iter()
                .find(|l| l.id.0 == id)
                .map(|l| l.name.clone())
                .or_else(|| {
                    cfg.params
                        .iter()
                        .find(|p| p.local.0 == id)
                        .map(|p| p.name.clone())
                })
                .unwrap_or_else(|| format!("l{id}")),
            SlotKey::Temp(id) => format!("_t{id}"),
            SlotKey::ReturnSlot => "_ret".to_string(),
        };
        let mut attrs = vec![
            ("name".to_string(), MlirAttr::Str(name)),
            ("ty".to_string(), MlirAttr::Str(ty.to_string())),
        ];
        if matches!(k, SlotKey::Local(id) if lowerer.addr_of_locals.contains(&id)) {
            attrs.push(("address_exposed".into(), MlirAttr::Bool(true)));
        }
        if let Some(avo_ty) = lowerer.avo_tys.get(&k)
            && let Ok(layout) = lowerer.value_layouts.memory_layout(avo_ty)
        {
            attrs.push(("size".into(), MlirAttr::Int(layout.size.max(1) as i64)));
            attrs.push(("align".into(), MlirAttr::Int(layout.align as i64)));
        }
        if async_poll_frame {
            let offset = async_next_offset;
            async_next_offset += if ty == MlirType::I128 { 16 } else { 8 };
            attrs.push(("async_slot_offset".to_string(), MlirAttr::Int(offset)));
            if let Some((param_idx, _)) = cfg
                .params
                .iter()
                .enumerate()
                .find(|(_, p)| SlotKey::Local(p.local.0) == k)
            {
                async_param_offsets.push((param_idx, offset));
            }
            entry_prologue.push(MlirOp::AvocetGeneric {
                op_name: "avocet.async_slot".to_string(),
                result: Some((slot_val, MlirType::AvocetPtr)),
                operands: Vec::new(),
                attrs,
            });
        } else {
            entry_prologue.push(MlirOp::AvocetGeneric {
                op_name: "avocet.alloca".to_string(),
                result: Some((slot_val, MlirType::AvocetPtr)),
                operands: Vec::new(),
                attrs,
            });
        }
    }
    for cursor in lowerer.map_cursors.values() {
        let (op_name, attrs) = if async_poll_frame {
            let offset = async_next_offset;
            async_next_offset += MAP_CURSOR_BYTES as i64;
            (
                "avocet.async_slot",
                vec![("async_slot_offset".into(), MlirAttr::Int(offset))],
            )
        } else {
            ("avocet.map_iter_storage", Vec::new())
        };
        entry_prologue.push(MlirOp::AvocetGeneric {
            op_name: op_name.into(),
            result: Some((cursor.clone(), MlirType::AvocetPtr)),
            operands: Vec::new(),
            attrs,
        });
    }
    // The frame keeps the address of a `mut` argument: the caller waits for the whole call, so
    // its place outlives every suspension.
    let mut async_ref_params: Vec<usize> = Vec::new();
    if async_poll_frame {
        for (idx, p) in cfg.params.iter().enumerate() {
            if by_slot_param(idx, p) {
                async_param_offsets.push((idx, async_next_offset));
                async_ref_params.push(idx);
                async_next_offset += 8;
            }
        }
    } else {
        for (idx, p) in cfg.params.iter().enumerate() {
            if by_slot_param(idx, p) {
                continue;
            }
            let key = SlotKey::Local(p.local.0);
            if let Some((slot_ptr, slot_ty)) = lowerer.slotted.get(&key).cloned() {
                entry_prologue.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.store".to_string(),
                    result: None,
                    operands: vec![
                        (MlirValue(format!("arg{idx}")), slot_ty),
                        (slot_ptr, MlirType::AvocetPtr),
                    ],
                    attrs: Vec::new(),
                });
            }
        }
    }

    let mut async_sleep_state: i64 = 0;

    let mut blocks = Vec::with_capacity(cfg.blocks.len() + 1);
    if bb0_has_preds {
        blocks.push(MlirBlock {
            label: "entry".to_string(),
            ops: std::mem::take(&mut entry_prologue),
            terminator: MlirTerminator::Br {
                target: "bb0".to_string(),
            },
        });
    }

    for (bb_idx, bb) in cfg.blocks.iter().enumerate() {
        let mut ops = if bb_idx == 0 && !bb0_has_preds {
            std::mem::take(&mut entry_prologue)
        } else {
            Vec::new()
        };

        for inst in &bb.insts {
            match inst {
                MirInst::StorageLive { .. } | MirInst::StorageDead { .. } => {}
                MirInst::Assign {
                    place,
                    rvalue,
                    span,
                } => {
                    if let Some(cursor) = lowerer.map_cursor(place)
                        && let MirRvalue::Call { callee, args } = rvalue
                        && callee == ".__map_for_keys"
                    {
                        let map = lowerer.lower_operand(&args[0].operand, &mut ops);
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.map_iter_begin".into(),
                            result: None,
                            operands: vec![map, (cursor, MlirType::AvocetPtr)],
                            attrs: Vec::new(),
                        });
                        continue;
                    }
                    if matches!(rvalue, MirRvalue::Lambda { .. })
                        && lowerer.native_par.is_lambda(place)
                    {
                        continue;
                    }
                    if lowerer.lower_native_par_producer(place, rvalue, *span, &mut ops) {
                        continue;
                    }
                    let expected_avo = lowerer.place_avo_ty(place);
                    let expected = match place {
                        MirPlace::Local { .. } | MirPlace::Temp(_) | MirPlace::ReturnSlot => {
                            place_root_slot(place).map(|k| lowerer.slot_ty(k))
                        }
                        MirPlace::Field { .. } | MirPlace::Index { .. } => {
                            expected_avo.as_ref().map(ty_to_mlir)
                        }
                    };
                    let (val, val_ty) = lowerer.lower_rvalue(
                        rvalue,
                        expected.as_ref(),
                        expected_avo.as_ref(),
                        *span,
                        &mut ops,
                    );
                    lowerer.write_place_with(place, val, val_ty, Displaced::Release, &mut ops);
                    if (native_release || wasm)
                        && let MirRvalue::DropReuse { place: old, .. } = rvalue
                    {
                        lowerer.release_reused_fields(cfg, place, old, &mut ops);
                    }
                }
                MirInst::CompoundAssign {
                    place,
                    op,
                    operand,
                    place_ty,
                    operand_ty,
                    ..
                } => {
                    let (cur_v, cur_ty) = lowerer.lower_place_read(place, &mut ops);
                    let (rhs_v, rhs_ty) = lowerer.lower_operand(operand, &mut ops);
                    if (native_release || lowerer.wasm)
                        && matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign)
                    {
                        let (result, result_ty) = lowerer.lower_checked_shift(
                            *op == AssignOp::ShlAssign,
                            (cur_v, cur_ty.clone()),
                            (rhs_v, rhs_ty),
                            (place_ty, operand_ty),
                            cur_ty,
                            &mut ops,
                        );
                        lowerer.write_place(place, result, result_ty, &mut ops);
                        continue;
                    }
                    let bin_op = match op {
                        AssignOp::AddAssign => BinaryOp::Add,
                        AssignOp::SubAssign => BinaryOp::Sub,
                        AssignOp::MulAssign => BinaryOp::Mul,
                        AssignOp::DivAssign => BinaryOp::Div,
                        AssignOp::ModAssign => BinaryOp::Mod,
                        AssignOp::BitAndAssign => BinaryOp::BitAnd,
                        AssignOp::BitXorAssign => BinaryOp::BitXor,
                        AssignOp::BitOrAssign => BinaryOp::BitOr,
                        AssignOp::ShlAssign => BinaryOp::Shl,
                        AssignOp::ShrAssign => BinaryOp::Shr,
                        AssignOp::Assign => {
                            lowerer.write_place_with(
                                place,
                                rhs_v,
                                rhs_ty,
                                Displaced::Release,
                                &mut ops,
                            );
                            continue;
                        }
                    };
                    let signs = [
                        lowerer.place_avo_ty(place).and_then(|ty| int_signed(&ty)),
                        lowerer.operand_signed(operand),
                    ];
                    if lowerer.wasm
                        && let Some(target) = lowerer
                            .place_avo_ty(place)
                            .filter(|ty| ty.narrow_int_range().is_some())
                    {
                        let (value, ty) = lowerer.lower_wasm_narrow_binop(
                            bin_op,
                            (cur_v, cur_ty),
                            (rhs_v, rhs_ty),
                            &target,
                            &mut ops,
                        );
                        lowerer.write_place(place, value, ty, &mut ops);
                        continue;
                    }
                    let (mut next_v, next_ty) = lowerer.lower_binop(
                        bin_op,
                        (cur_v, cur_ty),
                        (rhs_v, rhs_ty),
                        signs,
                        &mut ops,
                    );
                    // A narrow field keeps its declared type, so the backend checks the
                    // result's range (E3021), as Cranelift's native path does (Week 97).
                    if lowerer.native_release
                        && next_ty == MlirType::I64
                        && let Some(field_ty) = lowerer.place_avo_ty(place)
                        && field_ty.narrow_int_range().is_some()
                    {
                        let checked = lowerer.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.numeric_convert".to_string(),
                            result: Some((checked.clone(), MlirType::I64)),
                            operands: vec![(next_v, MlirType::I64)],
                            attrs: vec![
                                ("target".into(), MlirAttr::Type(ty_to_mlir(&field_ty))),
                                (
                                    "unsigned".into(),
                                    MlirAttr::Bool(matches!(
                                        field_ty,
                                        Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64
                                    )),
                                ),
                            ],
                        });
                        next_v = checked;
                    }
                    lowerer.write_place_with(place, next_v, next_ty, Displaced::Release, &mut ops);
                }
                MirInst::ListMove {
                    dst,
                    dst_index,
                    src,
                    src_index,
                    site,
                    span: _,
                } => {
                    let (dst_v, dst_ty) = lowerer.lower_place_read(dst, &mut ops);
                    let (dst_index_v, dst_index_ty) = lowerer.lower_operand(dst_index, &mut ops);
                    let (src_v, src_ty) = lowerer.lower_place_read(src, &mut ops);
                    let (src_index_v, src_index_ty) = lowerer.lower_operand(src_index, &mut ops);
                    let elem_ty = match lowerer.place_avo_ty(dst) {
                        Some(Ty::List(elem)) => *elem,
                        _ => Ty::Error,
                    };
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.list_move".to_string(),
                        result: None,
                        operands: vec![
                            (dst_v, dst_ty),
                            (dst_index_v, dst_index_ty),
                            (src_v, src_ty),
                            (src_index_v, src_index_ty),
                        ],
                        attrs: vec![
                            ("elem_size".to_string(), MlirAttr::Int(8)),
                            ("line".to_string(), MlirAttr::Int(site.0 as i64)),
                            ("col".to_string(), MlirAttr::Int(site.1 as i64)),
                            ("line".to_string(), MlirAttr::Int(site.0 as i64)),
                            ("col".to_string(), MlirAttr::Int(site.1 as i64)),
                            ("elem_ty".to_string(), MlirAttr::Str(elem_ty.to_string())),
                        ],
                    });
                }
                MirInst::ContractCheck {
                    kind,
                    condition,
                    operand,
                    target,
                    ..
                } => {
                    // A struct invariant checks the record `operand` holds after a field
                    // assignment, or the binding `target` names (Week 97).
                    let invariant = match kind {
                        ContractCheckKind::Invariant { struct_name, .. }
                            if native_release || wasm =>
                        {
                            let place = match (operand, target) {
                                (Some(MirOperand::Place(place)), _) => Some(place.clone()),
                                (None, Some(name)) if name == "_ret" => Some(MirPlace::ReturnSlot),
                                (None, Some(name)) => {
                                    lowerer.name_to_local.get(name).map(|&id| MirPlace::Local {
                                        id: avocet_hir::LocalId(id),
                                        name: name.clone(),
                                    })
                                }
                                _ => None,
                            };
                            // The record's type carries the arguments of a generic struct.
                            place.and_then(|place| {
                                let record_ty = lowerer.place_avo_ty(&place)?;
                                let record = lowerer.lower_place_read(&place, &mut ops).0;
                                lowerer.lower_invariant(
                                    struct_name,
                                    condition,
                                    (record, record_ty),
                                    &mut ops,
                                )
                            })
                        }
                        _ => None,
                    };
                    // A `requires` of a built-in function is checked at the call.
                    let at_call = *kind == ContractCheckKind::Requires && target.is_some();
                    let cond_v = if let Some(value) = invariant {
                        value
                    } else if wasm && matches!(kind, ContractCheckKind::Invariant { .. }) {
                        let value = lowerer.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.unsupported_invariant".into(),
                            result: Some((value.clone(), MlirType::I1)),
                            operands: Vec::new(),
                            attrs: vec![("expr".into(), MlirAttr::Str(condition.clone()))],
                        });
                        value
                    } else if !matches!(kind, ContractCheckKind::Invariant { .. })
                        && let Some(operand) = operand
                    {
                        let (value, ty) = lowerer.lower_operand(operand, &mut ops);
                        lowerer.coerce_type(value, &ty, &MlirType::I1, &mut ops)
                    } else {
                        lowerer.opaque_condition(condition, &mut ops)
                    };
                    match kind {
                        ContractCheckKind::Requires => {
                            if wasm || at_call {
                                ops.push(MlirOp::AvocetAssert {
                                    cond: cond_v.clone(),
                                    contract_kind: "requires".to_string(),
                                    expr_text: condition.clone(),
                                });
                            }
                            // `contract_opt` reads an assumption as a fact about the whole
                            // block and the parameters of this function. A check at a call is
                            // neither: it names the callee's parameters.
                            if !at_call {
                                ops.push(MlirOp::AvocetAssume {
                                    cond: cond_v,
                                    contract_kind: "requires".to_string(),
                                    expr_text: condition.clone(),
                                });
                            }
                        }
                        ContractCheckKind::Ensures => {
                            ops.push(MlirOp::AvocetAssert {
                                cond: cond_v,
                                contract_kind: "ensures".to_string(),
                                expr_text: condition.clone(),
                            });
                        }
                        ContractCheckKind::Invariant { struct_name, phase } => {
                            ops.push(MlirOp::AvocetAssert {
                                cond: cond_v,
                                contract_kind: format!("invariant:{struct_name}@{phase}"),
                                expr_text: condition.clone(),
                            });
                        }
                        ContractCheckKind::Assert => {
                            ops.push(MlirOp::AvocetAssert {
                                cond: cond_v,
                                contract_kind: "assert".to_string(),
                                expr_text: condition.clone(),
                            });
                        }
                    }
                }
                MirInst::DeferCleanup {
                    scope_depth,
                    defer_index,
                    summary,
                    ..
                } => {
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.defer_cleanup".to_string(),
                        result: None,
                        operands: Vec::new(),
                        attrs: vec![
                            (
                                "scope_depth".to_string(),
                                MlirAttr::Int(*scope_depth as i64),
                            ),
                            (
                                "defer_index".to_string(),
                                MlirAttr::Int(*defer_index as i64),
                            ),
                            ("summary".to_string(), MlirAttr::Str(summary.clone())),
                        ],
                    });
                }
                MirInst::Eval { rvalue, span } => {
                    if async_poll_frame
                        && let MirRvalue::Call { callee, args } = rvalue
                        && callee == "task.sleep_ms"
                        && let [delay] = args.as_slice()
                    {
                        async_sleep_state += 1;
                        let (d, dty) = lowerer.lower_operand(&delay.operand, &mut ops);
                        let d = lowerer.coerce_type(d, &dty, &MlirType::I64, &mut ops);
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.task_sleep_ms".to_string(),
                            result: None,
                            operands: vec![(d, MlirType::I64)],
                            attrs: vec![("state".to_string(), MlirAttr::Int(async_sleep_state))],
                        });
                        continue;
                    }
                    let _ = lowerer.lower_rvalue(rvalue, None, None, *span, &mut ops);
                }
                MirInst::Dup { place, ty } => {
                    let (v, mty) = lowerer.lower_place_read(place, &mut ops);
                    ops.push(MlirOp::AvocetDup {
                        value: v,
                        ty: mty,
                        avocet_ty: ty.to_string(),
                    });
                }
                MirInst::Drop { place, ty } => {
                    if lowerer.map_cursor(place).is_some() || lowerer.native_par.omit_drop(place) {
                        continue;
                    }
                    let (v, mty) = lowerer.lower_place_read(place, &mut ops);
                    lowerer.emit_value_drop(v, mty, ty, &mut ops);
                }
                // MVS copy-on-write: `avocet.make_unique` yields the object itself when it is
                // unique, or a copy holding its own references to the heap children, which the
                // place then holds.
                MirInst::MakeUnique { place, ty } => {
                    let (v, mty) = lowerer.lower_place_read(place, &mut ops);
                    let attrs = lowerer.make_unique_attrs(ty);
                    let res = lowerer.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.make_unique".to_string(),
                        result: Some((res.clone(), mty.clone())),
                        operands: vec![(v, mty.clone())],
                        attrs,
                    });
                    lowerer.write_place_with(place, res, mty, Displaced::Kept, &mut ops);
                }
                MirInst::PromoteAtomic {
                    place, promote_fn, ..
                } => {
                    let (v, mty) = lowerer.lower_place_read(place, &mut ops);
                    if native_release
                        && let Some(avo_ty) = lowerer.place_avo_ty(place)
                        && let Ok(plan) = avocet_mir::ReleasePlanner::new(
                            lowerer.value_layouts,
                            lowerer.enum_defs.values(),
                        )
                        .plan(&avo_ty)
                    {
                        lowerer
                            .emit_promote_plan_node(&plan, plan.root, v, mty, promote_fn, &mut ops);
                    } else {
                        ops.push(MlirOp::AvocetPromoteAtomic {
                            value: v,
                            ty: mty,
                            promote_fn: promote_fn.clone(),
                        });
                    }
                }
                // RFC-0004 rule 1: `avocet.ffi_pin` / `avocet.ffi_unpin` lower to
                // `avocet_pin_enter` / `avocet_pin_exit` runtime calls around the foreign call.
                MirInst::FfiPin { place, callee, .. } | MirInst::FfiUnpin { place, callee, .. } => {
                    let op_name = if matches!(inst, MirInst::FfiPin { .. }) {
                        "avocet.ffi_pin"
                    } else {
                        "avocet.ffi_unpin"
                    };
                    let (v, mty) = lowerer.lower_place_read(place, &mut ops);
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: op_name.to_string(),
                        result: None,
                        operands: vec![(v, mty)],
                        attrs: vec![("callee".to_string(), MlirAttr::Str(callee.clone()))],
                    });
                }
            }
        }

        let terminator = match &bb.terminator {
            MirTerminator::Goto { target } => MlirTerminator::Br {
                target: format!("bb{}", target.0),
            },
            MirTerminator::SwitchBool {
                cond,
                then_bb,
                else_bb,
            } => {
                let (cv, cty) = lowerer.lower_operand(cond, &mut ops);
                let c_bool = lowerer.coerce_type(cv, &cty, &MlirType::I1, &mut ops);
                MlirTerminator::CondBr {
                    cond: c_bool,
                    then_target: format!("bb{}", then_bb.0),
                    else_target: format!("bb{}", else_bb.0),
                }
            }
            MirTerminator::SwitchTry {
                scrutinee,
                ok_bb,
                err_bb,
            } => {
                let (sv, sty) = lowerer.lower_operand(scrutinee, &mut ops);
                let is_ok = lowerer.fresh_val();
                let optional = match scrutinee {
                    MirOperand::Place(place) => {
                        matches!(lowerer.place_avo_ty(place), Some(Ty::Optional(_)))
                    }
                    MirOperand::ConstNone => true,
                    _ => false,
                };
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.try_is_ok".to_string(),
                    result: Some((is_ok.clone(), MlirType::I1)),
                    operands: vec![(sv, sty)],
                    attrs: if wasm || native_release {
                        vec![("optional".into(), MlirAttr::Bool(optional))]
                    } else {
                        vec![]
                    },
                });
                MlirTerminator::CondBr {
                    cond: is_ok,
                    then_target: format!("bb{}", ok_bb.0),
                    else_target: format!("bb{}", err_bb.0),
                }
            }
            MirTerminator::SwitchReuse {
                token,
                reuse_bb,
                cow_bb,
            } => {
                let (tv, tty) = lowerer.lower_operand(token, &mut ops);
                let tok = lowerer.coerce_type(tv, &tty, &MlirType::AvocetReuseToken, &mut ops);
                let is_valid = lowerer.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.token_is_valid".to_string(),
                    result: Some((is_valid.clone(), MlirType::I1)),
                    operands: vec![(tok, MlirType::AvocetReuseToken)],
                    attrs: Vec::new(),
                });
                MlirTerminator::CondBr {
                    cond: is_valid,
                    then_target: format!("bb{}", reuse_bb.0),
                    else_target: format!("bb{}", cow_bb.0),
                }
            }
            MirTerminator::SwitchMatch {
                scrutinee,
                arms,
                otherwise,
            } => lower_switch_match(&mut lowerer, bb_idx, scrutinee, arms, *otherwise, &mut ops),
            MirTerminator::Return { value } => match (&lowerer.return_ty.clone(), value) {
                (Some(rty), Some(op)) => {
                    let (v, vty) = lowerer.lower_operand(op, &mut ops);
                    let signed = lowerer.operand_signed(op);
                    let rv = lowerer.coerce_int(v, &vty, rty, signed, &mut ops);
                    MlirTerminator::Return {
                        value: Some((rv, rty.clone())),
                    }
                }
                (Some(rty), None) => {
                    if async_poll_frame {
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.async_exit_none".to_string(),
                            result: None,
                            operands: Vec::new(),
                            attrs: Vec::new(),
                        });
                    }
                    let v = lowerer.emit_default_value(rty, &mut ops);
                    MlirTerminator::Return {
                        value: Some((v, rty.clone())),
                    }
                }
                (None, _) => MlirTerminator::Return { value: None },
            },
            MirTerminator::Unreachable => {
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.trap".to_string(),
                    result: None,
                    operands: Vec::new(),
                    attrs: vec![(
                        "reason".to_string(),
                        MlirAttr::Str("unreachable".to_string()),
                    )],
                });
                match lowerer.return_ty.clone() {
                    Some(rty) => {
                        let v = lowerer.emit_default_value(&rty, &mut ops);
                        MlirTerminator::Return {
                            value: Some((v, rty)),
                        }
                    }
                    None => MlirTerminator::Return { value: None },
                }
            }
        };

        blocks.push(MlirBlock {
            label: format!("bb{}", bb.id.0),
            ops,
            terminator,
        });
    }

    if !lowerer.native_par.allocas.is_empty() {
        blocks[0].ops.splice(..0, lowerer.native_par.allocas);
    }
    blocks.extend(lowerer.extra_blocks);

    let mut fn_attrs = vec![(
        "avocet.dialect_version".to_string(),
        MlirAttr::Str("0.1".to_string()),
    )];
    if cfg.elided_rc_pairs > 0 {
        fn_attrs.push((
            "avocet.elided_rc_pairs".to_string(),
            MlirAttr::Int(cfg.elided_rc_pairs as i64),
        ));
    }
    if async_poll_frame {
        fn_attrs.push(("avocet.async".to_string(), MlirAttr::Bool(true)));
        fn_attrs.push((
            "avocet.async_state_offset".to_string(),
            MlirAttr::Int(async_state_offset),
        ));
        fn_attrs.push((
            "avocet.async_frame_bytes".to_string(),
            MlirAttr::Int(async_next_offset),
        ));
        for (param_idx, offset) in async_param_offsets {
            fn_attrs.push((
                format!("avocet.async_param_offset_{param_idx}"),
                MlirAttr::Int(offset),
            ));
        }
        for param_idx in async_ref_params {
            fn_attrs.push((
                format!("avocet.async_param_ref_{param_idx}"),
                MlirAttr::Bool(true),
            ));
        }
    }

    MlirFunc {
        name: cfg.name.clone(),
        is_private,
        params,
        return_ty: lowerer.return_ty,
        attrs: fn_attrs,
        blocks,
    }
}

fn lower_switch_match(
    lowerer: &mut FnLowerer<'_>,
    bb_idx: usize,
    scrutinee: &MirOperand,
    arms: &[(String, BlockId)],
    otherwise: Option<BlockId>,
    ops: &mut Vec<MlirOp>,
) -> MlirTerminator {
    if arms.is_empty() {
        return match otherwise {
            Some(target) => MlirTerminator::Br {
                target: format!("bb{}", target.0),
            },
            None => match lowerer.return_ty.clone() {
                Some(rty) => {
                    let v = lowerer.emit_default_value(&rty, ops);
                    MlirTerminator::Return {
                        value: Some((v, rty)),
                    }
                }
                None => MlirTerminator::Return { value: None },
            },
        };
    }

    if arms.len() == 1 && otherwise.is_none() {
        return MlirTerminator::Br {
            target: format!("bb{}", arms[0].1.0),
        };
    }

    let (scrut_v, scrut_ty) = lowerer.lower_operand(scrutinee, ops);
    let fallback_label = match otherwise {
        Some(target) => format!("bb{}", target.0),
        None => format!("bb{}", arms.last().unwrap().1.0),
    };

    let check_count = if otherwise.is_some() {
        arms.len()
    } else {
        arms.len() - 1
    };

    // Emit the first arm check in the current block, and chain remaining arm checks into
    // synthetic dispatch blocks `bb{bb_idx}_match_{i}`.
    let first_cond = lowerer.fresh_val();
    ops.push(MlirOp::AvocetGeneric {
        op_name: "avocet.match_pattern".to_string(),
        result: Some((first_cond.clone(), MlirType::I1)),
        operands: vec![(scrut_v.clone(), scrut_ty.clone())],
        attrs: vec![("pattern".to_string(), MlirAttr::Str(arms[0].0.clone()))],
    });
    let first_else = if check_count == 1 {
        fallback_label.clone()
    } else {
        format!("bb{bb_idx}_match_1")
    };

    for (i, (pat, target_bb)) in arms.iter().enumerate().take(check_count).skip(1) {
        let mut d_ops = Vec::new();
        let cond = lowerer.fresh_val();
        d_ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.match_pattern".to_string(),
            result: Some((cond.clone(), MlirType::I1)),
            operands: vec![(scrut_v.clone(), scrut_ty.clone())],
            attrs: vec![("pattern".to_string(), MlirAttr::Str(pat.clone()))],
        });
        let next_else = if i + 1 == check_count {
            fallback_label.clone()
        } else {
            format!("bb{bb_idx}_match_{}", i + 1)
        };
        lowerer.extra_blocks.push(MlirBlock {
            label: format!("bb{bb_idx}_match_{i}"),
            ops: d_ops,
            terminator: MlirTerminator::CondBr {
                cond,
                then_target: format!("bb{}", target_bb.0),
                else_target: next_else,
            },
        });
    }

    MlirTerminator::CondBr {
        cond: first_cond,
        then_target: format!("bb{}", arms[0].1.0),
        else_target: first_else,
    }
}
