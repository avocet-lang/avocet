//! Slot analysis, entry frames, and direct-list parameters for MIR → `avocet` MLIR lowering.

use std::collections::{BTreeMap, HashMap, HashSet};

use avocet_hir::{LocalId, Ty};
use avocet_mir::{
    MirCfgBody, MirCfgParam, MirInst, MirOperand, MirPlace, MirRvalue, MirTerminator,
    ParamOwnership,
};

use super::{DirectListParams, FnLowerer, MAP_CURSOR_BYTES, SlotKey};
use crate::dialect::{MlirAttr, MlirOp, MlirType, MlirValue};

/// Finds the [`DirectListParams`] of `bodies`. MIR marks every operation that can replace the
/// list of a variable: assignment, `make_unique`, a `mut` method such as `push`, and a `mut`
/// argument of a function that itself replaces it.
pub(super) fn direct_list_params(bodies: &[&MirCfgBody]) -> DirectListParams {
    let mut direct: DirectListParams = bodies
        .iter()
        .flat_map(|cfg| {
            cfg.params
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    p.ownership == ParamOwnership::MutRef
                        && matches!(&p.ty, Ty::List(elem) if **elem == Ty::I64)
                })
                .map(|(i, _)| (cfg.name.clone(), i))
        })
        .collect();
    // A function value is called by its type, which passes every `mut` argument by slot.
    for rvalue in bodies
        .iter()
        .flat_map(|cfg| &cfg.blocks)
        .flat_map(|bb| &bb.insts)
    {
        if let MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } = rvalue
            && let MirRvalue::Call { callee, .. } = rvalue
            && let Some(target) = callee.strip_prefix("value.__closure$")
        {
            direct.retain(|(name, _)| name != target);
        }
    }
    loop {
        let replaced: Vec<_> = bodies
            .iter()
            .flat_map(|cfg| {
                cfg.params
                    .iter()
                    .enumerate()
                    .map(move |(i, p)| (*cfg, i, p))
            })
            .filter(|(cfg, i, _)| direct.contains(&(cfg.name.clone(), *i)))
            .filter(|(cfg, _, p)| replaces_list(cfg, p, &direct))
            .map(|(cfg, i, _)| (cfg.name.clone(), i))
            .collect();
        if replaced.is_empty() {
            return direct;
        }
        for param in replaced {
            direct.remove(&param);
        }
    }
}

/// Whether `cfg` can store another list in its parameter `param`.
fn replaces_list(cfg: &MirCfgBody, param: &MirCfgParam, direct: &DirectListParams) -> bool {
    let (key, name) = (SlotKey::Local(param.local.0), param.name.as_str());
    let rooted = |place: &MirPlace| place_root_slot(place) == Some(key);
    let is_variable = |place: &MirPlace| rooted(place) && !matches!(place, MirPlace::Index { .. });
    let replaced_by = |rvalue: &MirRvalue| match rvalue {
        MirRvalue::Call { callee, args } => {
            // The receiver of a built-in method is its first argument (`.push`) or is named by
            // the callee (`xs.push`).
            let mutating = callee
                .rsplit_once('.')
                .filter(|(_, method)| avocet_mir::MUTATING_METHODS.contains(method));
            mutating.is_some_and(|(receiver, _)| receiver == name)
                || args.iter().enumerate().any(|(i, arg)| {
                    (arg.pass_by_mut || i == 0 && mutating.is_some())
                        && matches!(&arg.operand, MirOperand::Place(place) if rooted(place))
                        && !direct.contains(&(callee.clone(), i))
                })
        }
        MirRvalue::DropReuse { place, .. } => rooted(place),
        _ => false,
    };
    cfg.blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .any(|inst| match inst {
            MirInst::Assign { place, rvalue, .. } => is_variable(place) || replaced_by(rvalue),
            MirInst::CompoundAssign { place, .. } => is_variable(place),
            MirInst::Eval { rvalue, .. } => replaced_by(rvalue),
            MirInst::MakeUnique { place, .. } => rooted(place),
            _ => false,
        })
}

pub(super) fn place_root_slot(place: &MirPlace) -> Option<SlotKey> {
    match place {
        MirPlace::Local { id, .. } => Some(SlotKey::Local(id.0)),
        MirPlace::Temp(t) => Some(SlotKey::Temp(t.0)),
        MirPlace::ReturnSlot => Some(SlotKey::ReturnSlot),
        MirPlace::Field { base, .. } | MirPlace::Index { base, .. } => place_root_slot(base),
    }
}

fn collect_operand_slot_uses(
    op: &MirOperand,
    bb_idx: usize,
    used_blocks: &mut HashMap<SlotKey, HashSet<usize>>,
) {
    if let MirOperand::Place(p) = op {
        if let Some(k) = place_root_slot(p) {
            used_blocks.entry(k).or_default().insert(bb_idx);
        }
        if let MirPlace::Index { index, .. } = p {
            collect_operand_slot_uses(index, bb_idx, used_blocks);
        }
    }
}

fn collect_rvalue_slot_uses(
    rvalue: &MirRvalue,
    bb_idx: usize,
    used_blocks: &mut HashMap<SlotKey, HashSet<usize>>,
) {
    match rvalue {
        MirRvalue::Use(op)
        | MirRvalue::Unary { operand: op, .. }
        | MirRvalue::NumericConvert { operand: op, .. }
        | MirRvalue::FloatUnary { operand: op, .. }
        | MirRvalue::UnwrapTry(op)
        | MirRvalue::PropagateTry(op)
        | MirRvalue::IterNext(op)
        | MirRvalue::VariantTag(op)
        | MirRvalue::VariantField { operand: op, .. } => {
            collect_operand_slot_uses(op, bb_idx, used_blocks)
        }
        MirRvalue::Binary { left, right, .. }
        | MirRvalue::FloatMinMax { left, right, .. }
        | MirRvalue::Shift { left, right, .. }
        | MirRvalue::StrAppendOwned { left, right } => {
            collect_operand_slot_uses(left, bb_idx, used_blocks);
            collect_operand_slot_uses(right, bb_idx, used_blocks);
        }
        MirRvalue::Call { args, .. } => {
            for a in args {
                collect_operand_slot_uses(&a.operand, bb_idx, used_blocks);
            }
        }
        MirRvalue::StructInit { fields, .. } | MirRvalue::StackStructInit { fields, .. } => {
            for (_, op) in fields {
                collect_operand_slot_uses(op, bb_idx, used_blocks);
            }
        }
        MirRvalue::ListInit(ops)
        | MirRvalue::StackListInit(ops)
        | MirRvalue::TupleInit(ops)
        | MirRvalue::StringInterp { parts: ops, .. } => {
            for op in ops {
                collect_operand_slot_uses(op, bb_idx, used_blocks);
            }
        }
        MirRvalue::MapInit(entries) => {
            for (k, v) in entries {
                collect_operand_slot_uses(k, bb_idx, used_blocks);
                collect_operand_slot_uses(v, bb_idx, used_blocks);
            }
        }
        MirRvalue::DropReuse { place, .. } => {
            if let Some(k) = place_root_slot(place) {
                used_blocks.entry(k).or_default().insert(bb_idx);
            }
        }
        MirRvalue::AllocAt { token, fields, .. } => {
            if let Some(tok) = token {
                collect_operand_slot_uses(tok, bb_idx, used_blocks);
            }
            for (_, op) in fields {
                collect_operand_slot_uses(op, bb_idx, used_blocks);
            }
        }
        MirRvalue::Lambda { .. } | MirRvalue::AsyncSpawn(_) => {}
    }
}

/// The lowering mode bits that slot analysis depends on.
#[derive(Clone, Copy)]
pub(super) struct SlotMode {
    pub(super) wasm: bool,
    pub(super) native_release: bool,
    pub(super) is_async: bool,
}

/// The result of [`analyze_slots`] for one function.
pub(super) struct SlotAnalysis {
    /// Variables that need an entry-block slot.
    pub(super) needs_slot: HashSet<SlotKey>,
    /// Locals whose address a foreign call takes.
    pub(super) addr_of_locals: HashSet<usize>,
    /// Private key-list temporaries of native Map loops, which are cursors instead of slots.
    pub(super) map_cursors: BTreeMap<usize, MlirValue>,
}

/// Where the variables of one function are written and used.
#[derive(Default)]
struct SlotUses {
    write_counts: HashMap<SlotKey, usize>,
    written_outside_entry: HashSet<SlotKey>,
    used_blocks: HashMap<SlotKey, HashSet<usize>>,
    def_block: HashMap<SlotKey, usize>,
    reuse_token_temps: HashSet<usize>,
    addr_of_locals: HashSet<usize>,
}

impl SlotUses {
    /// Records a native `ffi.addr_of` target, which must stay in memory across foreign calls,
    /// and gives it the pointee type the call names in `avo_tys` and `local_tys`.
    fn record_addr_of(
        &mut self,
        inst: &MirInst,
        mode: SlotMode,
        avo_tys: &mut HashMap<SlotKey, Ty>,
        local_tys: &mut HashMap<usize, MlirType>,
    ) {
        if mode.native_release
            && !mode.is_async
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
            self.addr_of_locals.insert(id.0);
            avo_tys.insert(SlotKey::Local(id.0), ty.clone());
            *self.write_counts.entry(SlotKey::Local(id.0)).or_insert(0) += 2;
            if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32 | Ty::U8 | Ty::U16 | Ty::U32) {
                local_tys.insert(id.0, MlirType::I64);
            }
        }
    }

    /// Records the places a call changes: the receiver of a mutating method and `mut` arguments.
    fn record_call_writes(
        &mut self,
        inst: &MirInst,
        bb_idx: usize,
        mode: SlotMode,
        wasm_named_receivers: &HashMap<String, avocet_hir::LocalId>,
        direct_lists: &DirectListParams,
    ) {
        if let MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } = inst
            && let MirRvalue::Call { callee, args } = rvalue
            && let Some((receiver, method, _)) =
                FnLowerer::wasm_method(wasm_named_receivers, callee, args)
            && matches!(
                method,
                "push" | "insert" | "__pop" | "__remove" | "remove" | "clear" | "set"
            )
            && let Some(key) = place_root_slot(&receiver)
        {
            *self.write_counts.entry(key).or_insert(0) += 2;
            self.used_blocks.entry(key).or_default().insert(bb_idx);
        }
        if (mode.wasm || mode.native_release)
            && let MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } = inst
            && let MirRvalue::Call { callee, args } = rvalue
        {
            for (i, arg) in args.iter().enumerate() {
                if arg.pass_by_mut
                    && let MirOperand::Place(place) = &arg.operand
                    && let Some(key) = place_root_slot(place)
                    && !direct_lists.contains(&(callee.clone(), i))
                {
                    *self.write_counts.entry(key).or_insert(0) += 2;
                    self.used_blocks.entry(key).or_default().insert(bb_idx);
                }
            }
        }
    }

    /// Records the places and operands `inst` itself writes and reads.
    fn record_inst(&mut self, inst: &MirInst, bb_idx: usize) {
        match inst {
            MirInst::Assign { place, rvalue, .. } => {
                if let Some(k) = place_root_slot(place) {
                    *self.write_counts.entry(k).or_insert(0) += 1;
                    self.def_block.entry(k).or_insert(bb_idx);
                    if bb_idx > 0 {
                        self.written_outside_entry.insert(k);
                    }
                    if matches!(rvalue, MirRvalue::DropReuse { .. })
                        && let SlotKey::Temp(tid) = k
                    {
                        self.reuse_token_temps.insert(tid);
                    }
                }
                collect_rvalue_slot_uses(rvalue, bb_idx, &mut self.used_blocks);
            }
            MirInst::CompoundAssign { place, operand, .. } => {
                if let Some(k) = place_root_slot(place) {
                    *self.write_counts.entry(k).or_insert(0) += 2;
                    self.written_outside_entry.insert(k);
                    self.used_blocks.entry(k).or_default().insert(bb_idx);
                }
                collect_operand_slot_uses(operand, bb_idx, &mut self.used_blocks);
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
                        self.used_blocks.entry(k).or_default().insert(bb_idx);
                        *self.write_counts.entry(k).or_insert(0) += usize::from(place == dst);
                    }
                }
                collect_operand_slot_uses(dst_index, bb_idx, &mut self.used_blocks);
                collect_operand_slot_uses(src_index, bb_idx, &mut self.used_blocks);
            }
            // Copy-on-write may store a copy back into the place it reads.
            MirInst::MakeUnique { place, .. } => {
                if let Some(k) = place_root_slot(place) {
                    *self.write_counts.entry(k).or_insert(0) += 2;
                    self.written_outside_entry.insert(k);
                    self.used_blocks.entry(k).or_default().insert(bb_idx);
                }
            }
            MirInst::Eval { rvalue, .. } => {
                collect_rvalue_slot_uses(rvalue, bb_idx, &mut self.used_blocks);
            }
            MirInst::Dup { place, .. }
            | MirInst::Drop { place, .. }
            | MirInst::PromoteAtomic { place, .. }
            | MirInst::FfiPin { place, .. }
            | MirInst::FfiUnpin { place, .. } => {
                if let Some(k) = place_root_slot(place) {
                    self.used_blocks.entry(k).or_default().insert(bb_idx);
                }
            }
            MirInst::StorageLive { .. }
            | MirInst::StorageDead { .. }
            | MirInst::ContractCheck { .. }
            | MirInst::DeferCleanup { .. } => {}
        }
    }

    fn record_terminator(&mut self, terminator: &MirTerminator, bb_idx: usize) {
        match terminator {
            MirTerminator::SwitchBool { cond: op, .. }
            | MirTerminator::SwitchTry { scrutinee: op, .. }
            | MirTerminator::SwitchReuse { token: op, .. }
            | MirTerminator::SwitchMatch { scrutinee: op, .. }
            | MirTerminator::Return { value: Some(op) } => {
                collect_operand_slot_uses(op, bb_idx, &mut self.used_blocks);
            }
            _ => {}
        }
    }

    /// The variables whose loads need a slot to be dominated by their stores.
    fn needs_slot(&self, cfg: &MirCfgBody) -> HashSet<SlotKey> {
        let mut needs_slot: HashSet<SlotKey> = HashSet::new();
        for p in &cfg.params {
            let k = SlotKey::Local(p.local.0);
            if p.is_mut
                || self.write_counts.get(&k).copied().unwrap_or(0) > 0
                || self.written_outside_entry.contains(&k)
            {
                needs_slot.insert(k);
            }
        }
        for (&k, &count) in &self.write_counts {
            let crosses_blocks = self.def_block.get(&k).is_some_and(|&db| {
                self.used_blocks
                    .get(&k)
                    .is_some_and(|ub| ub.iter().any(|&b| b != db))
            });
            let non_entry_local =
                self.written_outside_entry.contains(&k) && !matches!(k, SlotKey::Temp(_));
            if count > 1 || crosses_blocks || non_entry_local {
                needs_slot.insert(k);
            }
        }
        // Any variable read in a block where it wasn't defined in bb0 also gets a slot.
        for (&k, ub) in &self.used_blocks {
            if !self.def_block.contains_key(&k)
                && !cfg.params.iter().any(|p| SlotKey::Local(p.local.0) == k)
                && !ub.is_empty()
            {
                needs_slot.insert(k);
            }
        }
        needs_slot
    }
}

/// Finds the variables of `cfg` that need entry-block slots.
///
/// This also corrects the type tables: an `ffi.addr_of` target takes the pointee type the call
/// names (`avo_tys`, `local_tys`), and a reuse token is `!avocet.token` (`temp_tys`).
pub(super) fn analyze_slots(
    cfg: &MirCfgBody,
    mode: SlotMode,
    wasm_named_receivers: &HashMap<String, avocet_hir::LocalId>,
    direct_lists: &DirectListParams,
    avo_tys: &mut HashMap<SlotKey, Ty>,
    local_tys: &mut HashMap<usize, MlirType>,
    temp_tys: &mut HashMap<usize, MlirType>,
) -> SlotAnalysis {
    // Determine which locals/temps/ReturnSlot need entry-block `alloca` slots:
    // Any variable written > 1 time, written in a non-entry block (`bb_idx > 0`),
    // or mutable param gets an entry-block slot so every load/store strictly dominates!
    let mut uses = SlotUses::default();
    for (bb_idx, bb) in cfg.blocks.iter().enumerate() {
        for inst in &bb.insts {
            uses.record_addr_of(inst, mode, avo_tys, local_tys);
            uses.record_call_writes(inst, bb_idx, mode, wasm_named_receivers, direct_lists);
            uses.record_inst(inst, bb_idx);
        }
        uses.record_terminator(&bb.terminator, bb_idx);
    }

    // Reuse token temporaries always have MLIR type `!avocet.token`.
    for tid in &uses.reuse_token_temps {
        temp_tys.insert(*tid, MlirType::AvocetReuseToken);
    }

    let mut needs_slot = uses.needs_slot(cfg);

    // In native async functions every local, temp, and return slot lives directly inside
    // the coroutine frame so suspension points (`task.sleep_ms`) need no spill/reload.
    if mode.native_release && mode.is_async {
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

    let map_cursors: BTreeMap<_, _> = if mode.native_release {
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

    SlotAnalysis {
        needs_slot,
        addr_of_locals: uses.addr_of_locals,
        map_cursors,
    }
}

/// The storage the entry prologue gives to the variables of a function. In a native async
/// function they live in the coroutine frame, at the offsets recorded here.
pub(super) struct EntryFrame {
    pub(super) async_poll_frame: bool,
    pub(super) async_state_offset: i64,
    pub(super) async_frame_bytes: i64,
    pub(super) async_param_offsets: Vec<(usize, i64)>,
    pub(super) async_ref_params: Vec<usize>,
}

impl FnLowerer<'_> {
    /// Reserves the slot names of `needs_slot`. The entry prologue emits their storage.
    pub(super) fn reserve_slots(&mut self, needs_slot: HashSet<SlotKey>) {
        // Pre-reserve slot keys (actual `avocet.alloca` ops are emitted in `bb0` prologue).
        for k in needs_slot {
            let ty = self.slot_ty(k);
            let slot_name = match k {
                SlotKey::Local(id) => format!("slot_l{id}"),
                SlotKey::Temp(id) => format!("slot_t{id}"),
                SlotKey::ReturnSlot => "slot_ret".to_string(),
            };
            self.slotted.insert(k, (MlirValue(slot_name), ty));
        }
    }

    /// A `mut` parameter passed by slot address already is the slot.
    pub(super) fn by_slot_param(&self, cfg: &MirCfgBody, idx: usize, p: &MirCfgParam) -> bool {
        p.ownership == ParamOwnership::MutRef
            && (self.wasm
                || self.native_release && !self.direct_lists.contains(&(cfg.name.clone(), idx)))
    }

    /// Binds a parameter to its argument: as the slot itself when passed by slot address, or
    /// as a direct value unless the prologue stores it in a reserved slot.
    pub(super) fn bind_param(
        &mut self,
        key: SlotKey,
        arg_val: MlirValue,
        mlir_ty: MlirType,
        by_ref: bool,
    ) {
        if by_ref {
            self.slotted.insert(key, (arg_val, mlir_ty));
        } else if !self.slotted.contains_key(&key) {
            self.direct_ssa.insert(key, (arg_val, mlir_ty));
        }
    }

    /// Emits the entry prologue: deterministic slot storage, map cursors, and the stores of
    /// slotted parameters.
    pub(super) fn lower_entry_frame(
        &self,
        cfg: &MirCfgBody,
        is_async: bool,
        ops: &mut Vec<MlirOp>,
    ) -> EntryFrame {
        let mut sorted_slots: Vec<(SlotKey, MlirValue, MlirType)> = self
            .slotted
            .iter()
            .map(|(&k, (v, ty))| (k, v.clone(), ty.clone()))
            .collect();
        sorted_slots.sort_by_key(|(k, _, _)| match *k {
            SlotKey::Local(id) => (0u8, id),
            SlotKey::Temp(id) => (1u8, id),
            SlotKey::ReturnSlot => (2u8, 0),
        });
        let async_poll_frame = self.native_release && is_async;
        let async_state_offset: i64 = if matches!(self.return_ty, Some(MlirType::I128)) {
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
                .any(|(idx, p)| SlotKey::Local(p.local.0) == k && self.by_slot_param(cfg, idx, p))
            {
                continue;
            }
            let name = match k {
                SlotKey::Local(id) => cfg
                    .locals
                    .by_id(LocalId(id))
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
            if matches!(k, SlotKey::Local(id) if self.addr_of_locals.contains(&id)) {
                attrs.push(("address_exposed".into(), MlirAttr::Bool(true)));
            }
            if let Some(avo_ty) = self.avo_tys.get(&k)
                && let Ok(layout) = self.value_layouts.memory_layout(avo_ty)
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
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.async_slot".to_string(),
                    result: Some((slot_val, MlirType::AvocetPtr)),
                    operands: Vec::new(),
                    attrs,
                });
            } else {
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.alloca".to_string(),
                    result: Some((slot_val, MlirType::AvocetPtr)),
                    operands: Vec::new(),
                    attrs,
                });
            }
        }
        for cursor in self.map_cursors.values() {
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
            ops.push(MlirOp::AvocetGeneric {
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
                if self.by_slot_param(cfg, idx, p) {
                    async_param_offsets.push((idx, async_next_offset));
                    async_ref_params.push(idx);
                    async_next_offset += 8;
                }
            }
        } else {
            for (idx, p) in cfg.params.iter().enumerate() {
                if self.by_slot_param(cfg, idx, p) {
                    continue;
                }
                let key = SlotKey::Local(p.local.0);
                if let Some((slot_ptr, slot_ty)) = self.slotted.get(&key).cloned() {
                    ops.push(MlirOp::AvocetGeneric {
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

        EntryFrame {
            async_poll_frame,
            async_state_offset,
            async_frame_bytes: async_next_offset,
            async_param_offsets,
            async_ref_params,
        }
    }
}
