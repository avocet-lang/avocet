//! CFG MIR builder: lowers typed HIR/MIR functions, impl methods, and inline tests
//! into explicit basic blocks with LIFO `defer` cleanup on all exit paths (normal
//! return, scope exit, and `?` early propagation) and `requires`/`ensures`/`invariant`
//! contract checks.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use avocet_diag::{ByteSpan, SourceFile};
use avocet_hir::{
    FnSig, HirEnum, HirExprKind, HirPattern, HirPatternKind, HirStruct, LocalId, LocalInfo,
    StructId, Ty,
};
use avocet_parser::{AssignOp, BinaryOp, ContractKind};

use crate::cfg::{
    BasicBlock, BlockId, BodySource, ContractCheckKind, InvariantPhase, MirCfgArg, MirCfgBody,
    MirCfgLocal, MirCfgParam, MirInst, MirOperand, MirPlace, MirRvalue, MirTempInfo, MirTerminator,
    ParamOwnership, TempId,
};
use crate::contracts::{ClauseFn, MirContract};
use crate::invariants::{InvariantCheck, InvariantFns};
use crate::merge_bounds::{self, MergeLocals};
use crate::mir::{
    MirBlock, MirCallee, MirExpr, MirExprKind, MirIterationPlan, MirIterationSource, MirRange,
    MirStmt, MirStringPart,
};

mod evaluation_order;
mod json;
mod string_for;

#[derive(Clone)]
struct DeferEntry {
    scope_depth: usize,
    defer_index: usize,
    body: MirExpr,
    summary: String,
    span: ByteSpan,
}

struct MapWriteBack {
    map_place: MirPlace,
    key: MirOperand,
    site: (u32, u32),
    entry_temp: TempId,
    span: ByteSpan,
}

#[derive(Clone)]
struct ScopeFrame {
    depth: usize,
    locals: Vec<(LocalId, String)>,
    defers: Vec<DeferEntry>,
    map_iteration: Option<(TempId, TempId, ByteSpan)>,
}

/// A call of a closure expanded in place whose body is being lowered (see
/// [`MirBlock::ends_return`]).
#[derive(Clone)]
struct InlineCall {
    /// The number of scopes around the body.
    depth: usize,
    /// Where the value goes, unless the type is `()`.
    result: Option<TempId>,
    /// Where the enclosing body goes on.
    exit: BlockId,
}

/// Shared program metadata needed while lowering each function/method/test into CFG MIR.
pub(crate) struct CfgLoweringContext<'a> {
    pub(crate) source: &'a SourceFile,
    /// `source`, for the bodies to keep.
    shared_source: Arc<SourceFile>,
    pub(crate) fn_names: Vec<String>,
    pub(crate) structs: &'a [HirStruct],
    pub(crate) enums: &'a [HirEnum],
    /// Structs and enums of imported modules, by their qualified names (`module.Type`).
    pub(crate) imported_structs: &'a [HirStruct],
    pub(crate) imported_enums: &'a [HirEnum],
    pub(crate) native_tasks: bool,
    invariant_fns: &'a InvariantFns,
    struct_by_name: HashMap<String, StructId>,
}

impl<'a> CfgLoweringContext<'a> {
    pub(crate) fn new(
        source: &'a SourceFile,
        fn_sigs: &[FnSig],
        structs: &'a [HirStruct],
        enums: &'a [HirEnum],
        (imported_structs, imported_enums): (&'a [HirStruct], &'a [HirEnum]),
        invariant_fns: &'a InvariantFns,
    ) -> Self {
        let fn_names = fn_sigs.iter().map(|s| s.name.clone()).collect();
        let mut struct_by_name = HashMap::new();
        for s in structs {
            struct_by_name.insert(s.name.clone(), s.id);
        }
        Self {
            source,
            shared_source: Arc::new(source.clone()),
            fn_names,
            structs,
            enums,
            imported_structs,
            imported_enums,
            native_tasks: false,
            invariant_fns,
            struct_by_name,
        }
    }

    fn struct_for_ty(&self, ty: &Ty) -> Option<&HirStruct> {
        match ty {
            Ty::Named { name, .. } => self
                .struct_by_name
                .get(name)
                .and_then(|id| self.structs.get(id.0))
                .or_else(|| self.imported_structs.iter().find(|s| s.name == *name)),
            _ => None,
        }
    }

    pub(crate) fn build_fn_cfg(
        &self,
        display_name: String,
        sig: &FnSig,
        locals: &[LocalInfo],
        contracts: &[MirContract],
        body: &MirBlock,
    ) -> MirCfgBody {
        let mut params = Vec::new();
        for p in &sig.params {
            let local_id = p.local_id;
            params.push(MirCfgParam {
                local: local_id,
                name: p.name.clone(),
                ty: p.ty.clone(),
                is_mut: p.is_mut,
                ownership: if p.is_mut {
                    ParamOwnership::MutRef
                } else {
                    ParamOwnership::Borrowed
                },
            });
        }
        let mut builder = CfgFnBuilder::new(
            self,
            display_name,
            params,
            sig.return_type.clone(),
            locals,
            contracts,
        );
        builder.is_async = self.native_tasks && sig.is_async;
        builder.lower_function_body(body);
        builder.finish()
    }

    pub(crate) fn build_test_cfg(
        &self,
        test_name: &str,
        locals: &[LocalInfo],
        body: &MirBlock,
    ) -> MirCfgBody {
        let mut builder = CfgFnBuilder::new(
            self,
            format!("test \"{test_name}\""),
            Vec::new(),
            Ty::Unit,
            locals,
            &[],
        );
        builder.lower_function_body(body);
        builder.finish()
    }
}

type PatternPayload<'a> = Vec<(usize, &'a HirPattern, Ty)>;

/// Names the locals of one body so that a name identifies one binding. CFG MIR spells the
/// receiver of a builtin method, and an index inside it, by name (`b.items.push`, `t[i].push`),
/// so two bindings of one source name would be indistinguishable there.
///
/// Parameters keep their source names, which contract text refers to. A later binding of a name
/// already in use, or one spelled like a temporary (`_t0`), becomes `name#id`; `#` cannot occur
/// in a source identifier.
fn unique_local_names(params: &[MirCfgParam], locals: &[LocalInfo]) -> Vec<String> {
    let mut used: HashSet<&str> = params.iter().map(|p| p.name.as_str()).collect();
    let is_temp_spelling = |name: &str| {
        name.strip_prefix("_t")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    };
    locals
        .iter()
        .map(|l| {
            let is_param = params.iter().any(|p| p.local == l.id);
            if is_param || (!is_temp_spelling(&l.name) && used.insert(&l.name)) {
                l.name.clone()
            } else {
                format!("{}#{}", l.name, l.id.0)
            }
        })
        .collect()
}

struct CfgFnBuilder<'a> {
    ctx: &'a CfgLoweringContext<'a>,
    name: String,
    params: Vec<MirCfgParam>,
    return_type: Ty,
    locals: &'a [LocalInfo],
    /// The CFG name of each local (see [`unique_local_names`]).
    local_names: Vec<String>,
    contracts: &'a [MirContract],
    temps: Vec<MirTempInfo>,
    blocks: Vec<BasicBlock>,
    current_bb: BlockId,
    terminated: bool,
    scopes: Vec<ScopeFrame>,
    next_defer_index: usize,
    /// The calls around the current expression, innermost last.
    inline_calls: Vec<InlineCall>,
    /// Whether the body of a `defer` is being lowered. It has no cancellation checkpoints.
    in_defer: bool,
    /// Whether the cleanup of a cancelled task is being lowered. A `return` or `?` of a `defer`
    /// body does not end the cancellation.
    cancelling: bool,
    is_async: bool,
    /// `ffi.CStr` temps produced by `s.as_c_str()`, mapped to the borrowed `str` place that
    /// must stay pinned while a foreign call reads it (RFC-0004 rule 1).
    cstr_pin_sources: HashMap<TempId, MirPlace>,
    ascii_comparison_bytes: HashMap<LocalId, MirOperand>,
    /// Locals bound directly to a list element they borrow (see [`MirCfgLocal::borrowed`]).
    borrowed_locals: HashSet<LocalId>,
    map_item_fields: HashMap<LocalId, [MirOperand; 2]>,
    /// Lists that have the length of another list: results of `std.par.map` and `zip_map`, and
    /// immutable variables bound to a list.
    length_roots: Vec<(MirPlace, MirPlace)>,
    /// The entry values of the `old(...)` operands of each contract.
    old_values: Vec<Vec<MirOperand>>,
    /// The merge sorts whose element moves may be proven to be in bounds.
    merge_sorts: Vec<MergeLocals>,
}

impl<'a> CfgFnBuilder<'a> {
    fn new(
        ctx: &'a CfgLoweringContext<'a>,
        name: String,
        params: Vec<MirCfgParam>,
        return_type: Ty,
        locals: &'a [LocalInfo],
        contracts: &'a [MirContract],
    ) -> Self {
        let entry = BasicBlock {
            id: BlockId(0),
            label: "entry".to_string(),
            insts: Vec::new(),
            terminator: MirTerminator::Unreachable,
        };
        let local_names = unique_local_names(&params, locals);
        Self {
            ctx,
            name,
            params,
            return_type,
            locals,
            local_names,
            contracts,
            temps: Vec::new(),
            blocks: vec![entry],
            current_bb: BlockId(0),
            terminated: false,
            scopes: Vec::new(),
            next_defer_index: 0,
            inline_calls: Vec::new(),
            in_defer: false,
            cancelling: false,
            is_async: false,
            cstr_pin_sources: HashMap::new(),
            ascii_comparison_bytes: HashMap::new(),
            borrowed_locals: HashSet::new(),
            map_item_fields: HashMap::new(),
            length_roots: Vec::new(),
            old_values: Vec::new(),
            merge_sorts: Vec::new(),
        }
    }

    fn finish(self) -> MirCfgBody {
        let param_ids: std::collections::HashSet<LocalId> =
            self.params.iter().map(|p| p.local).collect();
        let cfg_locals = self
            .locals
            .iter()
            .zip(self.local_names)
            .map(|(l, name)| MirCfgLocal {
                id: l.id,
                name,
                ty: l.ty.clone(),
                is_mut: l.is_mut,
                is_param: param_ids.contains(&l.id),
                stack_promoted: false,
                borrowed: self.borrowed_locals.contains(&l.id),
                inline_arg: l.inline_arg,
            })
            .collect();
        let mut body = MirCfgBody {
            name: self.name,
            params: self.params,
            locals: cfg_locals,
            return_type: self.return_type,
            temps: self.temps,
            blocks: self.blocks,
            elided_rc_pairs: 0,
            control_flow: Default::default(),
            source: BodySource::new(self.ctx.shared_source.clone()),
        };
        // Only the CFG that code generation gets needs the proof.
        if self.ctx.native_tasks {
            merge_bounds::mark_moves_in_bounds(&mut body, &self.merge_sorts);
        }
        body
    }

    fn new_block(&mut self, label: impl Into<String>) -> BlockId {
        let id = BlockId(self.blocks.len());
        self.blocks.push(BasicBlock {
            id,
            label: label.into(),
            insts: Vec::new(),
            terminator: MirTerminator::Unreachable,
        });
        id
    }

    fn switch_to(&mut self, bb: BlockId) {
        self.current_bb = bb;
        self.terminated = false;
    }

    fn new_temp(&mut self, ty: Ty) -> TempId {
        let id = TempId(self.temps.len());
        self.temps.push(MirTempInfo {
            id,
            ty,
            stack_promoted: false,
        });
        id
    }

    fn push_inst(&mut self, inst: MirInst) {
        if !self.terminated {
            self.blocks[self.current_bb.0].insts.push(inst);
        }
    }

    fn set_terminator(&mut self, term: MirTerminator) {
        if !self.terminated {
            self.blocks[self.current_bb.0].terminator = term;
            self.terminated = true;
        }
    }

    fn push_scope(&mut self) {
        let depth = self.scopes.len();
        self.scopes.push(ScopeFrame {
            depth,
            locals: Vec::new(),
            defers: Vec::new(),
            map_iteration: None,
        });
    }

    /// Pops the innermost lexical scope, emitting its `defer` cleanups in LIFO order
    /// followed by `StorageDead` markers when the current block is still live.
    fn pop_scope_normal(&mut self) {
        self.emit_scope_exit();
        self.scopes.pop();
    }

    /// Emits the cleanups of the innermost scope. Each `defer` is taken off the scope before its
    /// body is lowered, so a `return` in the body runs the ones that are left.
    fn emit_scope_exit(&mut self) {
        while !self.terminated
            && let Some(entry) = self.scopes.last_mut().and_then(|scope| scope.defers.pop())
        {
            self.push_inst(MirInst::DeferCleanup {
                scope_depth: entry.scope_depth,
                defer_index: entry.defer_index,
                summary: entry.summary,
                span: entry.span,
            });
            let outer = std::mem::replace(&mut self.in_defer, true);
            let _ = self.lower_expr(&entry.body);
            self.in_defer = outer;
        }
        if self.terminated {
            return;
        }
        let Some(frame) = self.scopes.last_mut() else {
            return;
        };
        let locals = std::mem::take(&mut frame.locals);
        if let Some((map, keys, span)) = frame.map_iteration.take() {
            self.push_inst(MirInst::Eval {
                rvalue: map_iteration_call("$map_for_end", [map, keys]),
                span,
            });
        }
        for (local, name) in locals.into_iter().rev() {
            self.push_inst(MirInst::StorageDead { local, name });
        }
    }

    /// Emits the cleanups of the scopes inside the outermost `depth` ones, innermost first. The
    /// scopes stay active for the other branches of the CFG.
    fn emit_exit_to(&mut self, depth: usize) {
        let scopes = self.scopes.clone();
        let calls = self.inline_calls.clone();
        while self.scopes.len() > depth {
            // A `defer` outside the body of an expanded closure does not return from that call.
            let around = self.scopes.len();
            self.inline_calls.retain(|call| call.depth < around);
            self.pop_scope_normal();
        }
        self.scopes = scopes;
        self.inline_calls = calls;
    }

    /// Leaves the function with `value` in its return slot.
    fn emit_function_return(&mut self, value: Option<MirRvalue>, span: ByteSpan) {
        if self.cancelling {
            self.emit_exit_to(0);
            self.set_terminator(MirTerminator::Return { value: None });
            return;
        }
        let returned = value.is_some();
        if let Some(rvalue) = value {
            self.push_inst(MirInst::Assign {
                place: MirPlace::ReturnSlot,
                rvalue,
                span,
            });
        }
        self.emit_exit_to(0);
        self.emit_ensures_contracts();
        self.set_terminator(MirTerminator::Return {
            value: returned.then_some(MirOperand::Place(MirPlace::ReturnSlot)),
        });
    }

    /// Lowers the body of a closure expanded in place. A `return` in it leaves its scopes and
    /// goes on after the body.
    fn lower_call_body(&mut self, block: &MirBlock, ty: &Ty) -> MirOperand {
        let entry = self.current_bb;
        let call = InlineCall {
            depth: self.scopes.len(),
            result: (*ty != Ty::Unit).then(|| self.new_temp(ty.clone())),
            exit: self.new_block("call.exit"),
        };
        self.inline_calls.push(call.clone());
        let tail = self.lower_scoped_block(block);
        self.inline_calls.pop();
        self.emit_call_result(&call, tail, block.span);
        self.set_terminator(MirTerminator::Goto { target: call.exit });
        self.switch_to(call.exit);
        let reached = self.blocks[entry.0..].iter().any(
            |block| matches!(block.terminator, MirTerminator::Goto { target } if target == call.exit),
        );
        if !reached {
            self.set_terminator(MirTerminator::Unreachable);
        }
        call.result.map_or(MirOperand::ConstUnit, |result| {
            MirOperand::Place(MirPlace::Temp(result))
        })
    }

    fn emit_call_result(&mut self, call: &InlineCall, value: Option<MirOperand>, span: ByteSpan) {
        if let (Some(result), Some(value)) = (call.result, value) {
            self.push_inst(MirInst::Assign {
                place: MirPlace::Temp(result),
                rvalue: MirRvalue::Use(value),
                span,
            });
        }
    }

    fn emit_cancellation_checkpoint(&mut self, span: ByteSpan) {
        if !self.is_async || self.in_defer || self.terminated {
            return;
        }
        let cancelled = self.assign_temp(
            Ty::Bool,
            MirRvalue::Call {
                callee: "task.is_cancelled".into(),
                args: Vec::new(),
            },
            span,
        );
        let cleanup = self.new_block("await.cancelled");
        let resume = self.new_block("await.resume");
        self.set_terminator(MirTerminator::SwitchBool {
            cond: cancelled,
            then_bb: cleanup,
            else_bb: resume,
        });
        self.switch_to(cleanup);
        // Neither does a `return` of the closure calls around the checkpoint.
        let calls = std::mem::take(&mut self.inline_calls);
        self.cancelling = true;
        self.emit_function_return(None, span);
        self.cancelling = false;
        self.inline_calls = calls;
        self.switch_to(resume);
    }

    fn emit_entry_contracts(&mut self) {
        // 1. Preconditions (`requires`)
        let contracts = self.contracts;
        if !contracts.is_empty() {
            // A cancelled task does not start the body, so it checks nothing either.
            self.emit_cancellation_checkpoint(contracts[0].span);
        }
        for contract in contracts {
            if contract.kind == ContractKind::Requires {
                self.emit_clause_check(contract, ContractCheckKind::Requires, &[]);
            }
        }

        // 2. Capture the `old(...)` operands of `ensures` clauses
        for contract in contracts {
            let values = contract
                .olds
                .iter()
                .map(|old| self.call_clause(old, &[], contract.span))
                .collect();
            self.old_values.push(values);
        }
    }

    /// Finds the list whose length `place` has, or `None` if the list can change.
    fn length_root(&self, place: &MirPlace) -> Option<MirPlace> {
        let fixed = match place {
            MirPlace::Local { id, .. } => {
                self.locals.get(id.0).is_some_and(|local| !local.is_mut)
                    && !self.params.iter().any(|p| p.local == *id && p.is_mut)
            }
            MirPlace::Temp(_) => true,
            _ => false,
        };
        fixed.then(|| {
            self.length_roots
                .iter()
                .find(|(list, _)| list == place)
                .map_or_else(|| place.clone(), |(_, root)| root.clone())
        })
    }

    /// Records that `list` has the length of `source`, if neither can change.
    fn record_length(&mut self, list: &MirPlace, source: &MirOperand) {
        if let MirOperand::Place(source) = source
            && let Some(root) = self.length_root(source)
            && self.length_root(list).is_some()
        {
            self.length_roots.push((list.clone(), root));
        }
    }

    /// Checks `requires a.len == b.len` of `std.par.zip_map` before the call, unless both
    /// arguments have the length of one list or the function requires equal lengths itself.
    fn check_equal_lengths(&mut self, lowered: &[MirCfgArg], types: [&Ty; 2], span: ByteSpan) {
        let [a, b, ..] = lowered else {
            return;
        };
        let (MirOperand::Place(a), MirOperand::Place(b)) = (&a.operand, &b.operand) else {
            return;
        };
        if !types.iter().all(|ty| matches!(ty, Ty::List(_)))
            || a == b
            || self
                .length_root(a)
                .zip(self.length_root(b))
                .is_some_and(|(a, b)| a == b || self.requires_equal_lengths(&a, &b))
        {
            return;
        }
        let [left, right] = [a, b].map(|list| {
            let len = MirPlace::Field {
                base: Box::new(list.clone()),
                field: "len".to_string(),
            };
            self.assign_temp(Ty::I64, MirRvalue::Use(MirOperand::Place(len)), span)
        });
        let equal = self.assign_temp(
            Ty::Bool,
            MirRvalue::Binary {
                op: BinaryOp::Eq,
                left,
                right,
            },
            span,
        );
        self.push_inst(MirInst::ContractCheck {
            kind: ContractCheckKind::Requires,
            condition: "a.len == b.len".to_string(),
            target: Some("std.par.zip_map".to_string()),
            operand: Some(equal),
            message: None,
            site: None,
            span,
        });
    }

    /// Does a `requires` clause of this function state `a.len == b.len` for two parameters?
    /// `a` and `b` come from `length_root`, so the function cannot change them.
    fn requires_equal_lengths(&self, a: &MirPlace, b: &MirPlace) -> bool {
        let (MirPlace::Local { id: a, .. }, MirPlace::Local { id: b, .. }) = (a, b) else {
            return false;
        };
        self.contracts
            .iter()
            .flat_map(|contract| &contract.equal_lengths)
            .any(|(left, right)| (left, right) == (a, b) || (left, right) == (b, a))
    }

    fn emit_ensures_contracts(&mut self) {
        for (index, contract) in self.contracts.iter().enumerate() {
            if contract.kind == ContractKind::Ensures {
                let mut extra = self.old_values[index].clone();
                if contract.reads_result {
                    extra.push(MirOperand::Place(MirPlace::ReturnSlot));
                }
                self.emit_clause_check(contract, ContractCheckKind::Ensures, &extra);
            }
        }
    }

    fn emit_clause_check(
        &mut self,
        contract: &MirContract,
        kind: ContractCheckKind,
        extra: &[MirOperand],
    ) {
        let holds = self.call_clause(&contract.check, extra, contract.span);
        self.push_inst(MirInst::ContractCheck {
            kind,
            condition: contract.condition(),
            target: None,
            operand: Some(holds),
            message: None,
            site: None,
            span: contract.span,
        });
    }

    /// Calls the function generated for a part of a clause.
    fn call_clause(&mut self, f: &ClauseFn, extra: &[MirOperand], span: ByteSpan) -> MirOperand {
        let params = f.params.iter().map(|id| {
            MirOperand::Place(MirPlace::Local {
                id: *id,
                name: self.local_name(*id),
            })
        });
        let args = params
            .chain(extra.iter().cloned())
            .map(|operand| MirCfgArg {
                operand,
                pass_by_mut: false,
            })
            .collect();
        let callee = self.ctx.fn_names[f.id.0].clone();
        self.assign_temp(f.ty.clone(), MirRvalue::Call { callee, args }, span)
    }

    fn lower_function_body(&mut self, body: &MirBlock) {
        self.emit_entry_contracts();
        self.push_scope();
        let tail = self.lower_block_contents(body);
        if !self.terminated {
            if let Some(op) = tail {
                if self.return_type != Ty::Unit {
                    self.push_inst(MirInst::Assign {
                        place: MirPlace::ReturnSlot,
                        rvalue: MirRvalue::Use(op),
                        span: body.span,
                    });
                }
            }
            self.pop_scope_normal();
            self.emit_ensures_contracts();
            let ret_val = if self.return_type == Ty::Unit {
                None
            } else {
                Some(MirOperand::Place(MirPlace::ReturnSlot))
            };
            self.set_terminator(MirTerminator::Return { value: ret_val });
        } else {
            self.scopes.pop();
        }
    }

    fn lower_scoped_block(&mut self, block: &MirBlock) -> Option<MirOperand> {
        self.push_scope();
        let mut tail = self.lower_block_contents(block);
        // A tail that reads a binding of this block (`{ let out = []; ...; out }`) moves it
        // into a temp before the binding's `StorageDead`, so Perceus sees the value leave the
        // scope instead of dropping it there and reading it afterwards. So does one that reads
        // a variable which a `defer` of this block may change.
        if let (Some(MirOperand::Place(place)), Some(frame), Some(expr)) =
            (&tail, self.scopes.last(), block.tail_expr.as_deref())
            && !self.terminated
            && (!frame.defers.is_empty()
                || frame
                    .locals
                    .iter()
                    .any(|(id, _)| crate::perceus::place_root_is_local(place, *id)))
        {
            let temp = self.new_temp(expr.ty.clone());
            self.push_inst(MirInst::Assign {
                place: MirPlace::Temp(temp),
                rvalue: MirRvalue::Use(MirOperand::Place(place.clone())),
                span: expr.span,
            });
            tail = Some(MirOperand::Place(MirPlace::Temp(temp)));
        }
        self.pop_scope_normal();
        tail
    }

    fn lower_block_contents(&mut self, block: &MirBlock) -> Option<MirOperand> {
        for stmt in &block.stmts {
            if self.terminated {
                break;
            }
            self.lower_stmt(stmt);
        }
        if self.terminated {
            return None;
        }
        block.tail_expr.as_deref().map(|e| self.lower_expr(e))
    }

    fn lower_stmt(&mut self, stmt: &MirStmt) {
        match stmt {
            MirStmt::Let {
                local_id,
                value,
                span,
            } => {
                let name = self.local_name(*local_id);
                // A borrowed binding (RFC-0011) names the element place itself: the bounds-checked
                // read moves no reference into a temp. Any other value is bound as an owned one.
                let borrowed = self
                    .locals
                    .get(local_id.0)
                    .is_some_and(|l| l.borrowed && !l.is_mut)
                    && matches!(&value.kind, MirExprKind::Index { base, .. }
                        if matches!(base.ty, Ty::List(_))
                            && matches!(base.kind, MirExprKind::Local(_)));
                let val_op = if borrowed {
                    MirOperand::Place(self.lower_place(value, &[]))
                } else {
                    let inline_arg = self.locals.get(local_id.0).is_some_and(|l| l.inline_arg);
                    self.lower_expr_with_index_place(value, inline_arg)
                };
                if self.terminated {
                    return;
                }
                // A mutable borrowed binding is the cursor of a generated equality function
                // (DESIGN-FE-003): every value it is bound to is kept alive by a parameter, so
                // binding or rebinding it takes no reference.
                let cursor = self
                    .locals
                    .get(local_id.0)
                    .is_some_and(|l| l.borrowed && l.is_mut);
                if borrowed || cursor {
                    self.borrowed_locals.insert(*local_id);
                }
                self.push_inst(MirInst::StorageLive {
                    local: *local_id,
                    name: name.clone(),
                });
                if let Some(scope) = self.scopes.last_mut() {
                    scope.locals.push((*local_id, name.clone()));
                }
                let place = MirPlace::Local {
                    id: *local_id,
                    name,
                };
                if matches!(value.ty, Ty::List(_)) {
                    self.record_length(&place, &val_op);
                }
                self.push_inst(MirInst::Assign {
                    place,
                    rvalue: MirRvalue::Use(val_op),
                    span: *span,
                });
            }
            MirStmt::Const(_) => {}
            MirStmt::Assign {
                target,
                op,
                value,
                span,
            } => {
                let compound = *op != AssignOp::Assign;
                // Strings and durations have no in-place operator: the target takes the result
                // of `+` or `-` on the value it had.
                let operator = match (op, &target.ty) {
                    (AssignOp::AddAssign, Ty::Str | Ty::Named { .. }) => Some(BinaryOp::Add),
                    (AssignOp::SubAssign, Ty::Named { .. }) => Some(BinaryOp::Sub),
                    _ => None,
                };
                let target_place = self.lower_update_place(target, compound, &[value]);
                // The right side can change the Map entries around the target. The part that is
                // stored goes into the entries as they are then, so read them again.
                let reread = compound
                    && Self::expr_has_map_index(target, false)
                    && evaluation_order::changes_root(value, target);
                let mut staged =
                    compound.then(|| self.stage_map_entries(target, target_place.clone(), true));
                // A compound assignment reads its target before the right side runs (RFC-0022).
                // `CompoundAssign` reads it afterwards, so when that can be observed the operator
                // works on the value read here, and only a result that did not trap is stored.
                let early_read = staged
                    .as_ref()
                    .map(|(place, _)| place.clone())
                    .filter(|place| {
                        !self.terminated
                            && (operator.is_some()
                                || reread
                                || evaluation_order::must_read_before(place, &[value]))
                    })
                    .map(|place| {
                        let old = self.new_temp(target.ty.clone());
                        self.push_inst(MirInst::Assign {
                            place: MirPlace::Temp(old),
                            rvalue: MirRvalue::Use(MirOperand::Place(place)),
                            span: target.span,
                        });
                        MirPlace::Temp(old)
                    });
                let val_op = self.lower_expr(value);
                if self.terminated {
                    return;
                }
                if reread {
                    staged = None;
                }
                let (place, writebacks) =
                    staged.unwrap_or_else(|| self.stage_map_entries(target, target_place, false));
                if !compound {
                    // `xs = xs[0].children` releases `xs`, so take the part out of it first.
                    let val_op = match val_op {
                        MirOperand::Place(part)
                            if matches!(place, MirPlace::Local { .. })
                                && part != place
                                && evaluation_order::reads_root(&part, target) =>
                        {
                            self.assign_temp(
                                value.ty.clone(),
                                MirRvalue::Use(MirOperand::Place(part)),
                                value.span,
                            )
                        }
                        val_op => val_op,
                    };
                    self.push_inst(MirInst::Assign {
                        place: place.clone(),
                        rvalue: MirRvalue::Use(val_op),
                        span: *span,
                    });
                } else if let (Some(operator), Some(old)) = (operator, &early_read) {
                    let old = MirOperand::Place(old.clone());
                    let result = if target.ty.is_time_scalar() {
                        self.time_arithmetic(
                            operator,
                            (old, &target.ty),
                            (val_op, &value.ty),
                            &target.ty,
                            *span,
                        )
                    } else {
                        self.assign_temp(
                            target.ty.clone(),
                            MirRvalue::Binary {
                                op: operator,
                                left: old,
                                right: val_op,
                            },
                            *span,
                        )
                    };
                    self.push_inst(MirInst::Assign {
                        place: place.clone(),
                        rvalue: MirRvalue::Use(result),
                        span: *span,
                    });
                } else {
                    let compound_span = if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                        let spelling = if *op == AssignOp::ShlAssign {
                            "<<="
                        } else {
                            ">>="
                        };
                        self.ctx
                            .source
                            .operator_span(target.span, value.span, spelling)
                            .unwrap_or(*span)
                    } else {
                        *span
                    };
                    self.push_inst(MirInst::CompoundAssign {
                        place: early_read.clone().unwrap_or_else(|| place.clone()),
                        op: *op,
                        operand: val_op,
                        place_ty: target.ty.clone(),
                        operand_ty: value.ty.clone(),
                        span: compound_span,
                    });
                    if let Some(result) = early_read {
                        self.push_inst(MirInst::Assign {
                            place: place.clone(),
                            rvalue: MirRvalue::Use(MirOperand::Place(result)),
                            span: *span,
                        });
                    }
                }

                self.finish_update(target, &place, writebacks);
            }
            MirStmt::Return { value, span } => {
                let ret_op = value.as_ref().map(|v| self.lower_expr(v));
                if self.terminated {
                    return;
                }
                if let Some(call) = self.inline_calls.last().cloned() {
                    self.emit_call_result(&call, ret_op, *span);
                    self.emit_exit_to(call.depth);
                    self.set_terminator(MirTerminator::Goto { target: call.exit });
                    return;
                }
                // `return ()` has no value to store.
                let value = ret_op.filter(|_| self.return_type != Ty::Unit);
                self.emit_function_return(value.map(MirRvalue::Use), *span);
            }
            MirStmt::Assert {
                condition,
                message,
                span,
            } => {
                let cond_op = self.lower_expr(condition);
                if self.terminated {
                    return;
                }
                let raw = self.ctx.source.slice(condition.span).trim().to_string();
                let desc = if raw.is_empty() {
                    cond_op.to_string()
                } else {
                    raw
                };
                self.push_inst(MirInst::ContractCheck {
                    kind: ContractCheckKind::Assert,
                    condition: desc,
                    target: None,
                    operand: Some(cond_op),
                    message: message.as_ref().and_then(|m| match &m.kind {
                        MirExprKind::StringLit(text) => Some(text.clone()),
                        _ => None,
                    }),
                    site: None,
                    span: *span,
                });
            }
            MirStmt::While {
                condition, body, ..
            } => {
                let cond_bb = self.new_block("while.cond");
                let body_bb = self.new_block("while.body");
                let exit_bb = self.new_block("while.exit");

                self.set_terminator(MirTerminator::Goto { target: cond_bb });

                self.switch_to(cond_bb);
                let cond_op = self.lower_expr(condition);
                if !self.terminated {
                    self.set_terminator(MirTerminator::SwitchBool {
                        cond: cond_op,
                        then_bb: body_bb,
                        else_bb: exit_bb,
                    });
                }

                self.switch_to(body_bb);
                let _ = self.lower_scoped_block(body);
                if !self.terminated {
                    self.set_terminator(MirTerminator::Goto { target: cond_bb });
                }

                self.switch_to(exit_bb);
            }
            MirStmt::For {
                pattern,
                plan,
                body,
                span,
            } => self.lower_for(pattern, plan, body, *span),
            MirStmt::Defer { body, span } => {
                let summary = self
                    .ctx
                    .source
                    .slice(body.span)
                    .trim()
                    .lines()
                    .map(str::trim)
                    .collect::<Vec<_>>()
                    .join(" ");
                let defer_index = self.next_defer_index;
                self.next_defer_index += 1;
                if let Some(scope) = self.scopes.last_mut() {
                    let scope_depth = scope.depth;
                    scope.defers.push(DeferEntry {
                        scope_depth,
                        defer_index,
                        body: body.clone(),
                        summary,
                        span: *span,
                    });
                }
            }
            MirStmt::Expr(expr) => {
                let _ = self.lower_expr(expr);
            }
        }
    }

    fn lower_for(
        &mut self,
        pattern: &HirPattern,
        plan: &MirIterationPlan,
        body: &MirBlock,
        span: ByteSpan,
    ) {
        match plan.optimized_source() {
            MirIterationSource::Range(range) => self.lower_range_for(pattern, &range, body, span),
            MirIterationSource::Expression(iterable)
                if matches!(&iterable.ty, Ty::List(elem)
                    if simple_for_pattern(pattern) || self.pattern_lowerable(pattern, elem))
                    || iterable.ty == Ty::Str
                        && matches!(
                            pattern.kind,
                            HirPatternKind::Binding(_) | HirPatternKind::Wildcard
                        ) =>
            {
                if let Some(source) = string_for::source(&iterable) {
                    self.lower_string_for(pattern, source, body, span);
                } else {
                    self.lower_list_for(pattern, &iterable, body, span);
                }
            }
            MirIterationSource::Expression(iterable) if matches!(iterable.ty, Ty::Map { .. }) => {
                self.lower_map_for(pattern, &iterable, body, span);
            }
            MirIterationSource::Expression(iterable) => {
                let iter_op = self.lower_expr(&iterable);
                if self.terminated {
                    return;
                }
                let header_bb = self.new_block("for.header");
                let body_bb = self.new_block("for.body");
                let exit_bb = self.new_block("for.exit");

                self.set_terminator(MirTerminator::Goto { target: header_bb });

                self.switch_to(header_bb);
                let next_tmp = self.new_temp(Ty::Bool);
                self.push_inst(MirInst::Assign {
                    place: MirPlace::Temp(next_tmp),
                    rvalue: MirRvalue::IterNext(iter_op),
                    span,
                });
                self.set_terminator(MirTerminator::SwitchBool {
                    cond: MirOperand::Place(MirPlace::Temp(next_tmp)),
                    then_bb: body_bb,
                    else_bb: exit_bb,
                });

                self.switch_to(body_bb);
                let _ = self.lower_scoped_block(body);
                if !self.terminated {
                    self.set_terminator(MirTerminator::Goto { target: header_bb });
                }

                self.switch_to(exit_bb);
            }
        }
    }

    fn lower_range_for(
        &mut self,
        pattern: &HirPattern,
        range: &MirRange,
        body: &MirBlock,
        span: ByteSpan,
    ) {
        let exprs: Vec<&MirExpr> = range.expressions().collect();
        // The loop reads its bounds again for every item, after the body may have changed the
        // variables they came from.
        let mut bounds = exprs.iter().enumerate().map(|(i, expr)| {
            let bound = self.lower_operand(expr, &exprs[i + 1..]);
            let fixed = match &bound {
                MirOperand::Place(MirPlace::Local { id, .. }) => {
                    self.locals.get(id.0).is_some_and(|local| !local.is_mut)
                }
                MirOperand::Place(place) => matches!(place, MirPlace::Temp(_)),
                _ => true,
            };
            if fixed || i == 0 || self.terminated {
                bound
            } else {
                self.assign_temp(range.ty.clone(), MirRvalue::Use(bound), expr.span)
            }
        });
        let start = bounds.next().expect("a range has a start");
        let end = bounds.next().expect("a range has an end");
        let step = bounds
            .next()
            .unwrap_or_else(|| MirOperand::ConstInt("1".into()));
        drop(bounds);
        if self.terminated {
            return;
        }
        let cursor = self.new_temp(range.ty.clone());
        self.push_inst(MirInst::Assign {
            place: MirPlace::Temp(cursor),
            rvalue: MirRvalue::Use(start),
            span,
        });
        if range.step.is_some() {
            let nonzero = self.assign_temp(
                Ty::Bool,
                MirRvalue::Binary {
                    op: BinaryOp::Ne,
                    left: step.clone(),
                    right: MirOperand::ConstInt("0".into()),
                },
                range.span,
            );
            self.push_inst(MirInst::ContractCheck {
                kind: ContractCheckKind::Assert,
                condition: "range step != 0".into(),
                target: None,
                operand: Some(nonzero),
                message: Some("range step cannot be zero".into()),
                site: None,
                span: range.span,
            });
        }
        let header = self.new_block("range.header");
        let ascending_check = self.new_block("range.ascending");
        let descending_check = self.new_block("range.descending");
        let item = self.new_block("range.body");
        let exit = self.new_block("range.exit");
        self.set_terminator(MirTerminator::Goto { target: header });
        self.switch_to(header);
        let current = MirOperand::Place(MirPlace::Temp(cursor));
        let positive = self.assign_temp(
            Ty::Bool,
            MirRvalue::Binary {
                op: BinaryOp::Gt,
                left: step.clone(),
                right: MirOperand::ConstInt("0".into()),
            },
            span,
        );
        self.set_terminator(MirTerminator::SwitchBool {
            cond: positive.clone(),
            then_bb: ascending_check,
            else_bb: descending_check,
        });
        self.switch_to(ascending_check);
        let ascending = self.assign_temp(
            Ty::Bool,
            MirRvalue::Binary {
                op: BinaryOp::Lt,
                left: current.clone(),
                right: end.clone(),
            },
            span,
        );
        self.set_terminator(MirTerminator::SwitchBool {
            cond: ascending,
            then_bb: item,
            else_bb: exit,
        });
        self.switch_to(descending_check);
        let descending = self.assign_temp(
            Ty::Bool,
            MirRvalue::Binary {
                op: BinaryOp::Gt,
                left: current.clone(),
                right: end,
            },
            span,
        );
        self.set_terminator(MirTerminator::SwitchBool {
            cond: descending,
            then_bb: item,
            else_bb: exit,
        });
        self.switch_to(item);
        self.lower_pattern_bindings(pattern, &current, &range.ty, span);
        let _ = self.lower_scoped_block(body);
        if !self.terminated {
            let (min, max) = range.ty.int_range().expect("Range type is integer");
            let boundary = |value: i128| {
                if range.ty == Ty::U64 {
                    MirOperand::ConstU64(value.to_string())
                } else {
                    MirOperand::ConstInt(value.to_string())
                }
            };
            let ascending_advance = self.new_block("range.advance.ascending");
            let descending_check = self.new_block("range.advance.descending_check");
            let advance = self.new_block("range.advance");
            let unsigned = matches!(range.ty, Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64);
            if unsigned {
                self.set_terminator(MirTerminator::Goto {
                    target: ascending_advance,
                });
            } else {
                self.set_terminator(MirTerminator::SwitchBool {
                    cond: positive,
                    then_bb: ascending_advance,
                    else_bb: descending_check,
                });
            }
            self.switch_to(ascending_advance);
            let ascending_limit = self.assign_temp(
                range.ty.clone(),
                MirRvalue::Binary {
                    op: BinaryOp::Sub,
                    left: boundary(max),
                    right: step.clone(),
                },
                span,
            );
            let ascending_safe = self.assign_temp(
                Ty::Bool,
                MirRvalue::Binary {
                    op: BinaryOp::Le,
                    left: current.clone(),
                    right: ascending_limit,
                },
                span,
            );
            self.set_terminator(MirTerminator::SwitchBool {
                cond: ascending_safe,
                then_bb: advance,
                else_bb: exit,
            });
            if !unsigned {
                self.switch_to(descending_check);
                let descending_limit = self.assign_temp(
                    range.ty.clone(),
                    MirRvalue::Binary {
                        op: BinaryOp::Sub,
                        left: boundary(min),
                        right: step.clone(),
                    },
                    span,
                );
                let descending_safe = self.assign_temp(
                    Ty::Bool,
                    MirRvalue::Binary {
                        op: BinaryOp::Ge,
                        left: current.clone(),
                        right: descending_limit,
                    },
                    span,
                );
                self.set_terminator(MirTerminator::SwitchBool {
                    cond: descending_safe,
                    then_bb: advance,
                    else_bb: exit,
                });
            }
            self.switch_to(advance);
            self.push_inst(MirInst::Assign {
                place: MirPlace::Temp(cursor),
                rvalue: MirRvalue::Binary {
                    op: BinaryOp::Add,
                    left: current,
                    right: step,
                },
                span,
            });
            self.set_terminator(MirTerminator::Goto { target: header });
        }
        self.switch_to(exit);
    }

    /// `for x in xs` over a list, as the tree translator runs it: the list and its length are
    /// read once, then each pass binds element `idx` and advances `idx` before the body.
    fn lower_list_for(
        &mut self,
        pattern: &HirPattern,
        iterable: &MirExpr,
        body: &MirBlock,
        span: ByteSpan,
    ) {
        let iter_op = self.lower_expr(iterable);
        if self.terminated {
            return;
        }
        let list_ty = iterable.ty.clone();
        let list = self.new_temp(list_ty.clone());
        self.push_inst(MirInst::Assign {
            place: MirPlace::Temp(list),
            rvalue: MirRvalue::Use(iter_op),
            span,
        });
        let len = self.assign_temp(
            Ty::I64,
            MirRvalue::Use(MirOperand::Place(MirPlace::Field {
                base: Box::new(MirPlace::Temp(list)),
                field: "len".to_string(),
            })),
            span,
        );
        let idx = self.new_temp(Ty::I64);
        self.push_inst(MirInst::Assign {
            place: MirPlace::Temp(idx),
            rvalue: MirRvalue::Use(MirOperand::ConstInt("0".to_string())),
            span,
        });
        let header_bb = self.new_block("for.header");
        let body_bb = self.new_block("for.body");
        let exit_bb = self.new_block("for.exit");
        self.set_terminator(MirTerminator::Goto { target: header_bb });

        self.switch_to(header_bb);
        let more = self.assign_temp(
            Ty::Bool,
            MirRvalue::Binary {
                op: BinaryOp::Lt,
                left: MirOperand::Place(MirPlace::Temp(idx)),
                right: len,
            },
            span,
        );
        self.set_terminator(MirTerminator::SwitchBool {
            cond: more,
            then_bb: body_bb,
            else_bb: exit_bb,
        });

        self.switch_to(body_bb);
        let elem = MirOperand::Place(MirPlace::Index {
            site: (0, 0),
            base: Box::new(MirPlace::Temp(list)),
            index: Box::new(MirOperand::Place(MirPlace::Temp(idx))),
        });
        match (&pattern.kind, &list_ty) {
            (HirPatternKind::Binding(id), _) => {
                self.bind_pattern_local(*id, MirRvalue::Use(elem), span);
            }
            // `for Some(v) in xs` skips the items the pattern does not match: the test leaves
            // for the header, after the index has moved on.
            (_, Ty::List(elem_ty)) if !simple_for_pattern(pattern) => {
                let elem_ty = elem_ty.as_ref().clone();
                let item = self.assign_temp(elem_ty.clone(), MirRvalue::Use(elem), span);
                self.push_inst(MirInst::Assign {
                    place: MirPlace::Temp(idx),
                    rvalue: MirRvalue::Binary {
                        op: BinaryOp::Add,
                        left: MirOperand::Place(MirPlace::Temp(idx)),
                        right: MirOperand::ConstInt("1".to_string()),
                    },
                    span,
                });
                self.lower_pattern_test(pattern, &item, &elem_ty, header_bb, span);
                self.lower_pattern_bindings(pattern, &item, &elem_ty, span);
                let _ = self.lower_scoped_block(body);
                if !self.terminated {
                    self.set_terminator(MirTerminator::Goto { target: header_bb });
                }
                self.switch_to(exit_bb);
                return;
            }
            // `for (a, b) in pairs` binds each tuple element of the current item.
            (HirPatternKind::Tuple(items), Ty::List(elem_ty)) => {
                let item = self.new_temp(elem_ty.as_ref().clone());
                self.push_inst(MirInst::Assign {
                    place: MirPlace::Temp(item),
                    rvalue: MirRvalue::Use(elem),
                    span,
                });
                for (index, sub) in items.iter().enumerate() {
                    if let HirPatternKind::Binding(id) = sub.kind {
                        let field = MirOperand::Place(MirPlace::Field {
                            base: Box::new(MirPlace::Temp(item)),
                            field: index.to_string(),
                        });
                        self.bind_pattern_local(id, MirRvalue::Use(field), span);
                    }
                }
            }
            _ => {}
        }
        self.push_inst(MirInst::Assign {
            place: MirPlace::Temp(idx),
            rvalue: MirRvalue::Binary {
                op: BinaryOp::Add,
                left: MirOperand::Place(MirPlace::Temp(idx)),
                right: MirOperand::ConstInt("1".to_string()),
            },
            span,
        });
        let _ = self.lower_scoped_block(body);
        if !self.terminated {
            self.set_terminator(MirTerminator::Goto { target: header_bb });
        }
        self.switch_to(exit_bb);
    }

    /// The loop owns one snapshot. Its private key-list operand also identifies the
    /// borrowed cursor site when lowered to LLVM.
    fn lower_map_for(
        &mut self,
        pattern: &HirPattern,
        iterable: &MirExpr,
        body: &MirBlock,
        span: ByteSpan,
    ) {
        let Ty::Map { key, value } = &iterable.ty else {
            unreachable!("map loop guard checked the source type")
        };
        let key_ty = key.as_ref().clone();
        let value_ty = value.as_ref().clone();
        let source = self.lower_expr(iterable);
        if self.terminated {
            return;
        }
        self.push_scope();
        let map = self.new_temp(iterable.ty.clone());
        self.push_inst(MirInst::Assign {
            place: MirPlace::Temp(map),
            rvalue: MirRvalue::Use(source),
            span,
        });
        let keys = self.new_temp(Ty::List(Box::new(key_ty.clone())));
        self.push_inst(MirInst::Assign {
            place: MirPlace::Temp(keys),
            rvalue: map_iteration_call(".__map_for_keys", [map]),
            span,
        });
        self.scopes.last_mut().unwrap().map_iteration = Some((map, keys, span));
        let len = self.new_temp(Ty::I64);
        self.push_inst(MirInst::Assign {
            place: MirPlace::Temp(len),
            rvalue: MirRvalue::Use(MirOperand::Place(MirPlace::Field {
                base: Box::new(MirPlace::Temp(keys)),
                field: "len".into(),
            })),
            span,
        });
        let idx = self.new_temp(Ty::I64);
        self.push_inst(MirInst::Assign {
            place: MirPlace::Temp(idx),
            rvalue: MirRvalue::Use(MirOperand::ConstInt("0".into())),
            span,
        });
        let header_bb = self.new_block("map.for.header");
        let body_bb = self.new_block("map.for.body");
        let exit_bb = self.new_block("map.for.exit");
        self.set_terminator(MirTerminator::Goto { target: header_bb });

        self.switch_to(header_bb);
        let more = self.assign_temp(
            Ty::Bool,
            map_iteration_call("$map_for_next", [keys, idx, len]),
            span,
        );
        self.set_terminator(MirTerminator::SwitchBool {
            cond: more,
            then_bb: body_bb,
            else_bb: exit_bb,
        });

        self.switch_to(body_bb);
        let projected = match pattern.kind {
            HirPatternKind::Binding(id) => {
                map_item_projection_uses(body, id).map(|fields| (id, fields))
            }
            _ => None,
        };
        let pattern_uses_item = !matches!(pattern.kind, HirPatternKind::Wildcard);
        let (uses_key, uses_value) = match &pattern.kind {
            HirPatternKind::Tuple(parts) => (
                parts
                    .first()
                    .is_some_and(|p| !matches!(p.kind, HirPatternKind::Wildcard)),
                parts
                    .get(1)
                    .is_some_and(|p| !matches!(p.kind, HirPatternKind::Wildcard)),
            ),
            HirPatternKind::Binding(_) if let Some((_, [key, value])) = projected => (key, value),
            _ => (pattern_uses_item, pattern_uses_item),
        };
        let key_index = MirOperand::Place(MirPlace::Index {
            site: (0, 0),
            base: Box::new(MirPlace::Temp(keys)),
            index: Box::new(MirOperand::Place(MirPlace::Temp(idx))),
        });
        let value_op = if uses_value {
            self.assign_temp(
                value_ty.clone(),
                MirRvalue::Call {
                    callee: "value.__map_get".into(),
                    args: [MirOperand::Place(MirPlace::Temp(map)), key_index.clone()]
                        .into_iter()
                        .map(|operand| MirCfgArg {
                            operand,
                            pass_by_mut: false,
                        })
                        .collect(),
                },
                span,
            )
        } else {
            MirOperand::ConstUnit
        };
        let key_op = if uses_key {
            self.assign_temp(key_ty.clone(), MirRvalue::Use(key_index), span)
        } else {
            MirOperand::ConstUnit
        };
        self.push_inst(MirInst::Assign {
            place: MirPlace::Temp(idx),
            rvalue: map_iteration_call("$map_for_advance", [keys, idx]),
            span,
        });
        self.push_scope();
        match &pattern.kind {
            HirPatternKind::Tuple(parts) => {
                let fields = [(&key_op, &key_ty), (&value_op, &value_ty)];
                for (pat, (op, ty)) in parts.iter().zip(fields) {
                    self.lower_pattern_test(pat, op, ty, header_bb, span);
                }
                for (pat, (op, ty)) in parts.iter().zip(fields) {
                    self.lower_pattern_bindings(pat, op, ty, span);
                }
            }
            HirPatternKind::Binding(id) if projected.is_some() => {
                self.map_item_fields.insert(*id, [key_op, value_op]);
            }
            HirPatternKind::Binding(_) => {
                let item_ty = Ty::Tuple(vec![key_ty, value_ty]);
                let item = self.assign_temp(
                    item_ty.clone(),
                    MirRvalue::TupleInit(vec![key_op, value_op]),
                    span,
                );
                self.lower_pattern_bindings(pattern, &item, &item_ty, span);
            }
            _ => {}
        }
        let _ = self.lower_scoped_block(body);
        self.pop_scope_normal();
        if let Some((id, _)) = projected {
            self.map_item_fields.remove(&id);
        }
        if !self.terminated {
            self.set_terminator(MirTerminator::Goto { target: header_bb });
        }
        self.switch_to(exit_bb);
        self.pop_scope_normal();
    }

    fn index_site(&self, base: &MirExpr, index: &MirExpr) -> (u32, u32) {
        let source = self.ctx.source;
        source
            .index_bracket(base.span, index.span)
            .map_or((0, 0), |span| {
                let pos = source.line_col(span.start);
                (pos.line as u32, pos.col as u32)
            })
    }

    /// Lowers an operand that is read only after the expressions in `later` have run.
    ///
    /// `lower_expr` names a variable, field or element without reading it. When a later operand
    /// can change that place, or can run before a checked element read traps, the value is read
    /// into a temporary here. A later `mut` operation then sees a shared buffer and detaches it.
    fn lower_operand(&mut self, expr: &MirExpr, later: &[&MirExpr]) -> MirOperand {
        let operand = self.lower_expr(expr);
        self.keep_value(operand, expr, later)
    }

    /// Reads `operand`, the lowered `expr`, into a temporary if it must be read before `later`.
    fn keep_value(
        &mut self,
        operand: MirOperand,
        expr: &MirExpr,
        later: &[&MirExpr],
    ) -> MirOperand {
        match &operand {
            MirOperand::Place(place)
                if !self.terminated && evaluation_order::must_read_before(place, later) =>
            {
                self.assign_temp(expr.ty.clone(), MirRvalue::Use(operand), expr.span)
            }
            _ => operand,
        }
    }

    /// `left op right` on the nanosecond counts of `Duration` and `Instant` values, as checked
    /// `i64` arithmetic, so that every backend traps on overflow (`E3021`).
    fn time_arithmetic(
        &mut self,
        op: BinaryOp,
        left: (MirOperand, &Ty),
        right: (MirOperand, &Ty),
        ty: &Ty,
        span: ByteSpan,
    ) -> MirOperand {
        let [left, right] = [left, right].map(|(operand, from)| {
            if from.is_time_scalar() {
                self.convert_word(operand, &Ty::I64, span)
            } else {
                operand
            }
        });
        let nanos = self.assign_temp(Ty::I64, MirRvalue::Binary { op, left, right }, span);
        self.convert_word(nanos, ty, span)
    }

    /// Reads a time value as its `i64` nanosecond count, or the other way round.
    fn convert_word(&mut self, operand: MirOperand, target: &Ty, span: ByteSpan) -> MirOperand {
        self.assign_temp(
            target.clone(),
            MirRvalue::NumericConvert {
                target: target.clone(),
                operand,
            },
            span,
        )
    }

    /// The functions of `std.time` and the methods of `Duration` and `Instant` that are
    /// arithmetic on nanosecond counts.
    fn lower_time_call(
        &mut self,
        expr: &MirExpr,
        callee: &MirCallee,
        args: &[crate::mir::MirCallArg],
    ) -> Option<MirOperand> {
        if let (MirCallee::ImportedFunction { module, name }, [count]) = (callee, args)
            && let Some(unit) = duration_unit_nanos(module, name)
        {
            let count = self.lower_expr(&count.expr);
            if self.terminated {
                return Some(MirOperand::ConstUnit);
            }
            if unit == "1" {
                return Some(self.convert_word(count, &expr.ty, expr.span));
            }
            let unit = MirOperand::ConstInt(unit.into());
            let (count, unit) = ((count, &Ty::I64), (unit, &Ty::I64));
            return Some(self.time_arithmetic(BinaryOp::Mul, count, unit, &expr.ty, expr.span));
        }
        let MirCallee::Dynamic(callee) = callee else {
            return None;
        };
        let MirExprKind::Field { base, field } = &callee.kind else {
            return None;
        };
        if !base.ty.is_time_scalar() {
            return None;
        }
        let op = match (field.as_str(), args) {
            ("mul", [_]) => BinaryOp::Mul,
            ("plus", [_]) => BinaryOp::Add,
            ("since", [_]) => BinaryOp::Sub,
            ("abs", []) => return Some(self.lower_duration_abs(base, expr)),
            ("elapsed", []) => {
                let start = self.lower_expr(base);
                if self.terminated {
                    return Some(MirOperand::ConstUnit);
                }
                let now = self.assign_temp(
                    base.ty.clone(),
                    MirRvalue::Call {
                        callee: "std.time.now".to_string(),
                        args: Vec::new(),
                    },
                    expr.span,
                );
                let (now, start) = ((now, &base.ty), (start, &base.ty));
                return Some(self.time_arithmetic(BinaryOp::Sub, now, start, &expr.ty, expr.span));
            }
            _ => return None,
        };
        let arg = &args[0].expr;
        let left = self.lower_operand(base, &[arg]);
        let right = self.lower_expr(arg);
        if self.terminated {
            return Some(MirOperand::ConstUnit);
        }
        let (left, right) = ((left, &base.ty), (right, &arg.ty));
        Some(self.time_arithmetic(op, left, right, &expr.ty, expr.span))
    }

    /// `d.abs()`: `0 - d` when `d` is negative.
    fn lower_duration_abs(&mut self, value: &MirExpr, expr: &MirExpr) -> MirOperand {
        let value_op = self.lower_expr(value);
        if self.terminated {
            return MirOperand::ConstUnit;
        }
        let nanos = self.convert_word(value_op, &Ty::I64, expr.span);
        let zero = || MirOperand::ConstInt("0".into());
        let result = self.new_temp(Ty::I64);
        let set = |place, rvalue| MirInst::Assign {
            place: MirPlace::Temp(place),
            rvalue,
            span: expr.span,
        };
        self.push_inst(set(result, MirRvalue::Use(nanos.clone())));
        let negative = self.assign_temp(
            Ty::Bool,
            MirRvalue::Binary {
                op: BinaryOp::Lt,
                left: nanos.clone(),
                right: zero(),
            },
            expr.span,
        );
        let negate = self.new_block("abs.negate");
        let merge = self.new_block("abs.merge");
        self.set_terminator(MirTerminator::SwitchBool {
            cond: negative,
            then_bb: negate,
            else_bb: merge,
        });
        self.switch_to(negate);
        let negated = self.assign_temp(
            Ty::I64,
            MirRvalue::Binary {
                op: BinaryOp::Sub,
                left: zero(),
                right: nanos,
            },
            expr.span,
        );
        self.push_inst(set(result, MirRvalue::Use(negated)));
        self.set_terminator(MirTerminator::Goto { target: merge });
        self.switch_to(merge);
        self.convert_word(
            MirOperand::Place(MirPlace::Temp(result)),
            &expr.ty,
            expr.span,
        )
    }

    /// The operand a branch tests. A bare `none` has no type of its own, so the test reads it
    /// from a temporary of the type of `expr`.
    fn tested_operand(&mut self, operand: MirOperand, expr: &MirExpr) -> MirOperand {
        if matches!(operand, MirOperand::ConstNone) && !self.terminated {
            self.assign_temp(expr.ty.clone(), MirRvalue::Use(operand), expr.span)
        } else {
            operand
        }
    }

    /// Lowers operands that are all evaluated, left to right, before any of them is used.
    fn lower_operands(&mut self, exprs: &[&MirExpr]) -> Vec<MirOperand> {
        exprs
            .iter()
            .enumerate()
            .map(|(i, expr)| self.lower_operand(expr, &exprs[i + 1..]))
            .collect()
    }

    /// Normalizes a field/index operand inside a `List` or `Map` index place into a temporary
    /// so every backend consumes a simple index/key operand (`Const* | Local | Temp`), and
    /// evaluates it once before RHS / `MakeUnique`.
    fn materialize_index_operand(
        &mut self,
        base_ty: &Ty,
        index: &MirExpr,
        idx_op: MirOperand,
    ) -> MirOperand {
        if !self.terminated
            && matches!(base_ty, Ty::List(_) | Ty::Map { .. })
            && matches!(
                idx_op,
                MirOperand::Place(MirPlace::Field { .. } | MirPlace::Index { .. })
            )
        {
            self.assign_temp(index.ty.clone(), MirRvalue::Use(idx_op), index.span)
        } else {
            idx_op
        }
    }

    fn expr_has_map_index(expr: &MirExpr, include_self: bool) -> bool {
        match &expr.kind {
            MirExprKind::Field { base, .. } => Self::expr_has_map_index(base, true),
            MirExprKind::Index { base, .. } => {
                (include_self && matches!(base.ty, Ty::Map { .. }))
                    || Self::expr_has_map_index(base, true)
            }
            _ => false,
        }
    }

    /// Names the place an assignment or a `mut` receiver updates. Its Map entries are read by
    /// [`Self::stage_map_entries`] only when the update happens, after `later` has run.
    fn lower_update_place(
        &mut self,
        expr: &MirExpr,
        stage_leaf_map: bool,
        later: &[&MirExpr],
    ) -> MirPlace {
        if Self::expr_has_map_index(expr, stage_leaf_map) {
            self.lower_mut_argument_place(expr, later)
        } else {
            self.lower_place(expr, later)
        }
    }

    /// Checks an invariant of the record of type `ty` in `record`, or all of them, and only those
    /// that read the field `changed`.
    fn check_record(
        &mut self,
        ty: &Ty,
        record: &MirPlace,
        changed: Option<&str>,
        phase: InvariantPhase,
        site: ByteSpan,
    ) {
        let ctx = self.ctx;
        let Some(def) = ctx.struct_for_ty(ty) else {
            return;
        };
        for (index, invariant) in def.invariants.iter().enumerate() {
            let reads = |field: &str| {
                invariant
                    .reads
                    .iter()
                    .any(|&at| def.fields[at].name == field)
            };
            if self.terminated || changed.is_some_and(|field| !reads(field)) {
                continue;
            }
            let check = InvariantCheck {
                def,
                ty,
                index,
                phase,
                site,
            };
            let temp = self.new_temp(Ty::Bool);
            for inst in check.insts(ctx.invariant_fns, record, temp) {
                self.push_inst(inst);
            }
        }
    }

    /// Checks the records that contain `place`, which `target` names and which just changed, the
    /// innermost first. It ends at a Map entry that a temporary holds.
    fn check_enclosing_records(&mut self, target: &MirExpr, place: &MirPlace, site: ByteSpan) {
        let (mut expr, mut place) = (target, place);
        loop {
            (expr, place) = match (&expr.kind, place) {
                (MirExprKind::Field { base, field }, MirPlace::Field { base: record, .. }) => {
                    let phase = InvariantPhase::FieldAssign;
                    self.check_record(&base.ty, record, Some(field), phase, site);
                    (base, record)
                }
                (
                    MirExprKind::Index { base, .. },
                    MirPlace::Index {
                        base: container, ..
                    },
                ) => (base, container),
                _ => return,
            };
        }
    }

    /// Finishes the update of `place`, which `target` names: checks the invariants of the
    /// records that contain it and stores the Map entries on the way to it. An entry is checked
    /// before it is stored.
    fn finish_update(&mut self, target: &MirExpr, place: &MirPlace, writebacks: Vec<MapWriteBack>) {
        self.check_enclosing_records(target, place, target.span);
        let mut expr = target;
        for wb in writebacks.into_iter().rev() {
            // The entry is a part of the record that holds the Map.
            let map = loop {
                match &expr.kind {
                    MirExprKind::Index { base, .. } if expr.span == wb.span => break Some(base),
                    MirExprKind::Index { base, .. } | MirExprKind::Field { base, .. } => {
                        expr = base;
                    }
                    _ => break None,
                }
            };
            let map_place = wb.map_place.clone();
            self.store_map_entry(wb);
            if let Some(map) = map {
                self.check_enclosing_records(map, &map_place, target.span);
                expr = map;
            }
        }
    }

    /// Names the storage of a target or a non-local `mut` argument. Its indexes and keys are evaluated
    /// here, once, and keep their value even if the call changes the variables they came from.
    fn lower_mut_argument_place(&mut self, expr: &MirExpr, later: &[&MirExpr]) -> MirPlace {
        let mut place = self.lower_place(expr, later);
        let mut cur = &mut place;
        loop {
            match cur {
                MirPlace::Field { base, .. } => cur = base,
                MirPlace::Index { base, index, .. } => {
                    if let MirOperand::Place(MirPlace::Local { id, .. }) = &**index
                        && let Some(local) = self.locals.get(id.0)
                        && local.is_mut
                    {
                        let read = MirRvalue::Use((**index).clone());
                        **index = self.assign_temp(local.ty.clone(), read, expr.span);
                    }
                    cur = base;
                }
                _ => return place,
            }
        }
    }

    /// Replaces each Map entry on the way to `place`, the lowered `expr`, by an owned temporary
    /// that holds its current value. The write-backs store the temporaries after the update.
    fn stage_map_entries(
        &mut self,
        expr: &MirExpr,
        place: MirPlace,
        stage_leaf_map: bool,
    ) -> (MirPlace, Vec<MapWriteBack>) {
        match (&expr.kind, place) {
            (MirExprKind::Field { base: expr, .. }, MirPlace::Field { base, field }) => {
                let (base, writebacks) = self.stage_map_entries(expr, *base, true);
                let base = Box::new(base);
                (MirPlace::Field { base, field }, writebacks)
            }
            (
                MirExprKind::Index {
                    base: container, ..
                },
                MirPlace::Index { base, index, site },
            ) => {
                let (base, mut writebacks) = self.stage_map_entries(container, *base, true);
                if !(stage_leaf_map && matches!(container.ty, Ty::Map { .. })) {
                    let base = Box::new(base);
                    return (MirPlace::Index { base, index, site }, writebacks);
                }
                let entry_temp = self.read_map_entry(&base, &index, site, expr);
                writebacks.push(MapWriteBack {
                    map_place: base,
                    key: *index,
                    site,
                    entry_temp,
                    span: expr.span,
                });
                (MirPlace::Temp(entry_temp), writebacks)
            }
            (_, place) => (place, Vec::new()),
        }
    }

    /// Reads the Map entry `expr` into an owned temporary.
    fn read_map_entry(
        &mut self,
        map_place: &MirPlace,
        key: &MirOperand,
        site: (u32, u32),
        expr: &MirExpr,
    ) -> TempId {
        let entry_temp = self.new_temp(expr.ty.clone());
        if !self.terminated {
            let rvalue = if self.ctx.native_tasks {
                MirRvalue::Call {
                    callee: "value.__map_get".into(),
                    args: [MirOperand::Place(map_place.clone()), key.clone()]
                        .into_iter()
                        .map(|operand| MirCfgArg {
                            operand,
                            pass_by_mut: false,
                        })
                        .collect(),
                }
            } else {
                MirRvalue::Use(MirOperand::Place(MirPlace::Index {
                    base: Box::new(map_place.clone()),
                    index: Box::new(key.clone()),
                    site,
                }))
            };
            self.push_inst(MirInst::Assign {
                place: MirPlace::Temp(entry_temp),
                rvalue,
                span: expr.span,
            });
        }
        entry_temp
    }

    fn store_map_entry(&mut self, entry: MapWriteBack) {
        self.push_inst(MirInst::Assign {
            place: MirPlace::Index {
                base: Box::new(entry.map_place),
                index: Box::new(entry.key),
                site: entry.site,
            },
            rvalue: MirRvalue::Use(MirOperand::Place(MirPlace::Temp(entry.entry_temp))),
            span: entry.span,
        });
    }

    fn map_item_field(&self, base: &MirExpr, field: &str) -> Option<MirPlace> {
        let MirExprKind::Local(id) = base.kind else {
            return None;
        };
        let index = map_item_field_index(field)?;
        let MirOperand::Place(place) = &self.map_item_fields.get(&id)?[index] else {
            return None;
        };
        Some(place.clone())
    }

    /// Names the place of `expr`; its index operands keep their value while `later` runs.
    fn lower_place(&mut self, expr: &MirExpr, later: &[&MirExpr]) -> MirPlace {
        match &expr.kind {
            MirExprKind::Local(id) => MirPlace::Local {
                id: *id,
                name: self.local_name(*id),
            },
            MirExprKind::Field { base, field } => {
                if let Some(place) = self.map_item_field(base, field) {
                    return place;
                }
                let base_place = self.lower_place(base, later);
                MirPlace::Field {
                    base: Box::new(base_place),
                    field: field.clone(),
                }
            }
            MirExprKind::Index { base, index } => {
                let after_base: Vec<&MirExpr> = std::iter::once(&**index)
                    .chain(later.iter().copied())
                    .collect();
                let base_place = self.lower_place(base, &after_base);
                let raw_idx = self.lower_operand(index, later);
                let idx_op = self.materialize_index_operand(&base.ty, index, raw_idx);
                MirPlace::Index {
                    base: Box::new(base_place),
                    index: Box::new(idx_op),
                    site: self.index_site(base, index),
                }
            }
            _ => self.lower_value_place(expr),
        }
    }

    /// Evaluates `expr` as a value and names the place that holds it.
    fn lower_value_place(&mut self, expr: &MirExpr) -> MirPlace {
        match self.lower_expr(expr) {
            MirOperand::Place(place) => place,
            other => {
                let tmp = self.new_temp(expr.ty.clone());
                self.push_inst(MirInst::Assign {
                    place: MirPlace::Temp(tmp),
                    rvalue: MirRvalue::Use(other),
                    span: expr.span,
                });
                MirPlace::Temp(tmp)
            }
        }
    }

    fn lower_expr(&mut self, expr: &MirExpr) -> MirOperand {
        self.lower_expr_with_index_place(expr, false)
    }

    /// An inline argument binding reads a list element itself, at the original evaluation
    /// point. It needs no second temporary between the checked read and the binding.
    fn lower_expr_with_index_place(&mut self, expr: &MirExpr, index_place: bool) -> MirOperand {
        if self.terminated {
            return MirOperand::ConstUnit;
        }
        match &expr.kind {
            MirExprKind::IntLit(v) if expr.ty == Ty::U64 => MirOperand::ConstU64(v.clone()),
            MirExprKind::IntLit(v) => MirOperand::ConstInt(v.clone()),
            MirExprKind::FloatLit(v) if expr.ty == Ty::F32 => MirOperand::ConstFloat32(v.clone()),
            MirExprKind::FloatLit(v) => MirOperand::ConstFloat(v.clone()),
            MirExprKind::StringLit(v) => MirOperand::ConstStr(v.clone()),
            MirExprKind::BoolLit(b) => MirOperand::ConstBool(*b),
            MirExprKind::NoneLit => MirOperand::ConstNone,
            MirExprKind::Local(id) => MirOperand::Place(MirPlace::Local {
                id: *id,
                name: self.local_name(*id),
            }),
            MirExprKind::ConstRef { name, decl_span } => MirOperand::ConstRef {
                name: name.clone(),
                decl_span: *decl_span,
            },
            MirExprKind::FnRef(id) => {
                let name = self
                    .ctx
                    .fn_names
                    .get(id.0)
                    .cloned()
                    .unwrap_or_else(|| format!("fn#{}", id.0));
                MirOperand::FnRef { id: *id, name }
            }
            MirExprKind::ResultRef => MirOperand::Place(MirPlace::ReturnSlot),
            MirExprKind::EnumVariant { enum_id, variant } => {
                let enum_name = enum_name_of(self.ctx.enums, *enum_id, &expr.ty);
                let variant = MirOperand::EnumVariant {
                    enum_id: *enum_id,
                    name: format!("{enum_name}.{variant}"),
                };
                // A unit variant allocates a box: give it a temporary Perceus can release.
                if crate::perceus::needs_rc(&expr.ty) && !matches!(expr.ty, Ty::Fn { .. }) {
                    self.assign_temp(expr.ty.clone(), MirRvalue::Use(variant), expr.span)
                } else {
                    variant
                }
            }
            MirExprKind::StringInterp(parts) => {
                let mut has_format_spec = false;
                let mut exprs = Vec::with_capacity(parts.len());
                for p in parts {
                    if let MirStringPart::Expr {
                        expr, format_spec, ..
                    } = p
                    {
                        has_format_spec |= format_spec.is_some();
                        exprs.push(&**expr);
                    }
                }
                let mut values = self.lower_operands(&exprs).into_iter();
                let ops = parts
                    .iter()
                    .map(|p| match p {
                        MirStringPart::Literal(lit) => MirOperand::ConstStr(lit.clone()),
                        MirStringPart::Expr { .. } => {
                            values.next().expect("one operand per expression part")
                        }
                    })
                    .collect();
                self.assign_temp(
                    expr.ty.clone(),
                    MirRvalue::StringInterp {
                        parts: ops,
                        has_format_spec,
                    },
                    expr.span,
                )
            }
            MirExprKind::ListLit(elems) => {
                let ops = self.lower_operands(&elems.iter().collect::<Vec<_>>());
                self.assign_temp(expr.ty.clone(), MirRvalue::ListInit(ops), expr.span)
            }
            MirExprKind::TupleLit(elems) => {
                let ops = self.lower_operands(&elems.iter().collect::<Vec<_>>());
                self.assign_temp(expr.ty.clone(), MirRvalue::TupleInit(ops), expr.span)
            }
            MirExprKind::MapLit(entries) => {
                let exprs: Vec<&MirExpr> =
                    entries.iter().flat_map(|e| [&e.key, &e.value]).collect();
                let mut values = self.lower_operands(&exprs).into_iter();
                let mut ops = Vec::with_capacity(entries.len());
                while let (Some(key), Some(value)) = (values.next(), values.next()) {
                    ops.push((key, value));
                }
                self.assign_temp(expr.ty.clone(), MirRvalue::MapInit(ops), expr.span)
            }
            MirExprKind::StructLit {
                struct_id,
                enum_variant,
                fields,
            } => {
                let values: Vec<&MirExpr> = fields.iter().map(|f| &f.value).collect();
                let mut lowered_fields: Vec<_> = fields
                    .iter()
                    .map(|f| f.name.clone())
                    .zip(self.lower_operands(&values))
                    .collect();
                // Omitted fields take their declared default. Scalar literal defaults become
                // explicit constant operands, so the record is complete in the CFG.
                // By the type's name: a record of another module carries that module's id, or
                // none when this module names it through an import (`lib.Plain { .. }`).
                let def = if enum_variant.is_none() {
                    self.ctx
                        .struct_for_ty(&expr.ty)
                        .or_else(|| struct_id.and_then(|sid| self.ctx.structs.get(sid.0)))
                } else {
                    None
                };
                if let Some(def) = def {
                    for field in &def.fields {
                        if fields.iter().any(|f| f.name == field.name) {
                            continue;
                        }
                        let Some(default) = &field.default else {
                            continue;
                        };
                        let constant = match &default.kind {
                            HirExprKind::IntLit(raw) if default.ty == Ty::U64 => {
                                MirOperand::ConstU64(raw.clone())
                            }
                            HirExprKind::IntLit(raw) => MirOperand::ConstInt(raw.clone()),
                            HirExprKind::FloatLit(raw) if default.ty == Ty::F32 => {
                                MirOperand::ConstFloat32(raw.clone())
                            }
                            HirExprKind::FloatLit(raw) => MirOperand::ConstFloat(raw.clone()),
                            HirExprKind::BoolLit(b) => MirOperand::ConstBool(*b),
                            _ => continue,
                        };
                        lowered_fields.push((field.name.clone(), constant));
                    }
                }
                // The type's name first: a record of another module carries that module's id.
                let type_name = if let (Some(_), Ty::Named { name, .. }) = (struct_id, &expr.ty) {
                    name.clone()
                } else if let Some(sid) = struct_id {
                    self.ctx
                        .structs
                        .get(sid.0)
                        .map_or_else(|| expr.ty.to_string(), |s| s.name.clone())
                } else if let Some((eid, vname)) = enum_variant {
                    let ename = enum_name_of(self.ctx.enums, *eid, &expr.ty);
                    format!("{ename}.{vname}")
                } else {
                    expr.ty.to_string()
                };

                let result_op = self.assign_temp(
                    expr.ty.clone(),
                    MirRvalue::StructInit {
                        struct_id: *struct_id,
                        type_name: type_name.clone(),
                        fields: lowered_fields,
                    },
                    expr.span,
                );

                if let (Some(_), MirOperand::Place(record)) = (def, &result_op) {
                    let phase = InvariantPhase::Construct;
                    self.check_record(&expr.ty, record, None, phase, expr.span);
                }
                result_op
            }
            MirExprKind::Lambda { params, .. } => {
                let names = params.iter().map(|p| p.name.clone()).collect();
                self.assign_temp(
                    expr.ty.clone(),
                    MirRvalue::Lambda { params: names },
                    expr.span,
                )
            }
            MirExprKind::Unary { op, operand } => {
                let operand_op = self.lower_expr(operand);
                if self.ctx.native_tasks && *op == avocet_parser::UnaryOp::Await {
                    let result = if operand.ty.named_type_name() == Some("TaskHandle") {
                        self.assign_temp(
                            expr.ty.clone(),
                            MirRvalue::Call {
                                callee: "task.__await".into(),
                                args: vec![MirCfgArg {
                                    operand: operand_op,
                                    pass_by_mut: false,
                                }],
                            },
                            expr.span,
                        )
                    } else {
                        operand_op
                    };
                    self.emit_cancellation_checkpoint(expr.span);
                    return result;
                }
                self.assign_temp(
                    expr.ty.clone(),
                    MirRvalue::Unary {
                        op: *op,
                        operand: operand_op,
                    },
                    expr.span,
                )
            }
            // `??` is short-circuiting: evaluate the fallback only on the `none` / `Err` path.
            MirExprKind::Binary {
                op: BinaryOp::Coalesce,
                left,
                right,
                ..
            } => {
                let scrutinee = self.lower_expr(left);
                if self.terminated {
                    return MirOperand::ConstUnit;
                }
                let scrutinee = self.tested_operand(scrutinee, left);
                let some_bb = self.new_block("coalesce.some");
                let none_bb = self.new_block("coalesce.none");
                let merge_bb = self.new_block("coalesce.merge");
                let result = self.new_temp(expr.ty.clone());
                self.set_terminator(MirTerminator::SwitchTry {
                    scrutinee: scrutinee.clone(),
                    ok_bb: some_bb,
                    err_bb: none_bb,
                });

                self.switch_to(some_bb);
                self.push_inst(MirInst::Assign {
                    place: MirPlace::Temp(result),
                    rvalue: MirRvalue::UnwrapTry(scrutinee),
                    span: expr.span,
                });
                self.set_terminator(MirTerminator::Goto { target: merge_bb });

                self.switch_to(none_bb);
                let fallback = self.lower_expr(right);
                if !self.terminated {
                    self.push_inst(MirInst::Assign {
                        place: MirPlace::Temp(result),
                        rvalue: MirRvalue::Use(fallback),
                        span: expr.span,
                    });
                    self.set_terminator(MirTerminator::Goto { target: merge_bb });
                }

                self.switch_to(merge_bb);
                MirOperand::Place(MirPlace::Temp(result))
            }
            // `and`/`or` evaluate their right operand only when it decides the result.
            MirExprKind::Binary {
                op: op @ (BinaryOp::And | BinaryOp::Or),
                left,
                right,
                ..
            } => {
                let lhs = self.lower_expr(left);
                if self.terminated {
                    return MirOperand::ConstUnit;
                }
                let result = self.new_temp(Ty::Bool);
                self.push_inst(MirInst::Assign {
                    place: MirPlace::Temp(result),
                    rvalue: MirRvalue::Use(lhs.clone()),
                    span: expr.span,
                });
                let rhs_bb = self.new_block("logic.rhs");
                // The short-circuit edge gets its own block, so a value whose last use is in the
                // right operand is released there on the path that skips it.
                let short_bb = self.new_block("logic.short");
                let merge_bb = self.new_block("logic.merge");
                let (then_bb, else_bb) = if *op == BinaryOp::And {
                    (rhs_bb, short_bb)
                } else {
                    (short_bb, rhs_bb)
                };
                self.set_terminator(MirTerminator::SwitchBool {
                    cond: lhs,
                    then_bb,
                    else_bb,
                });
                self.switch_to(short_bb);
                self.set_terminator(MirTerminator::Goto { target: merge_bb });
                self.switch_to(rhs_bb);
                let rhs = self.lower_expr(right);
                if !self.terminated {
                    self.push_inst(MirInst::Assign {
                        place: MirPlace::Temp(result),
                        rvalue: MirRvalue::Use(rhs),
                        span: expr.span,
                    });
                    self.set_terminator(MirTerminator::Goto { target: merge_bb });
                }
                self.switch_to(merge_bb);
                MirOperand::Place(MirPlace::Temp(result))
            }
            MirExprKind::Binary {
                op,
                left,
                right,
                value_eq_plan,
                ..
            } => {
                if let Some((id, ascii)) = string_for::ascii_comparison(expr)
                    && let Some(byte) = self.ascii_comparison_bytes.get(&id).cloned()
                {
                    return self.assign_temp(
                        Ty::Bool,
                        MirRvalue::Binary {
                            op: *op,
                            left: byte,
                            right: MirOperand::ConstInt(ascii.to_string()),
                        },
                        expr.span,
                    );
                }
                // A structural comparison calls the generated equality function of its type
                // (DESIGN-FE-003); `!=` negates the result of the same call. The Map function's
                // own body is the one place that keeps the Map comparison.
                if let Some(plan) = value_eq_plan
                    && matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                    && crate::value_eq_glue::eq_lowering(plan, plan.root)
                        == crate::value_eq_glue::EqLowering::Function
                {
                    let ty = &plan.node(plan.root).ty;
                    let callee = crate::value_eq_glue::eq_function_name(ty);
                    let is_map = matches!(
                        plan.node(plan.root).kind,
                        avocet_hir::ValueEqKind::MapEq { .. }
                    );
                    if !(is_map && callee == self.name) {
                        let lhs = self.lower_operand(left, &[&**right]);
                        let rhs = self.lower_expr(right);
                        let args = [lhs, rhs]
                            .into_iter()
                            .map(|operand| MirCfgArg {
                                operand,
                                pass_by_mut: false,
                            })
                            .collect();
                        let equal =
                            self.assign_temp(Ty::Bool, MirRvalue::Call { callee, args }, expr.span);
                        return if *op == BinaryOp::Ne {
                            self.assign_temp(
                                Ty::Bool,
                                MirRvalue::Unary {
                                    op: avocet_parser::UnaryOp::Not,
                                    operand: equal,
                                },
                                expr.span,
                            )
                        } else {
                            equal
                        };
                    }
                }
                let lhs = self.lower_operand(left, &[&**right]);
                let rhs = self.lower_expr(right);
                if expr.ty.is_time_scalar() && !self.terminated {
                    return self.time_arithmetic(
                        *op,
                        (lhs, &left.ty),
                        (rhs, &right.ty),
                        &expr.ty,
                        expr.span,
                    );
                }
                let span = if matches!(op, BinaryOp::Div | BinaryOp::Mod) {
                    right.span
                } else if matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
                    let spelling = if *op == BinaryOp::Shl { "<<" } else { ">>" };
                    self.ctx
                        .source
                        .operator_span(left.span, right.span, spelling)
                        .unwrap_or(expr.span)
                } else {
                    expr.span
                };
                let rvalue = if matches!(op, BinaryOp::Shl | BinaryOp::Shr) {
                    MirRvalue::Shift {
                        op: *op,
                        left: lhs,
                        right: rhs,
                        left_ty: left.ty.clone(),
                        right_ty: right.ty.clone(),
                    }
                } else {
                    MirRvalue::Binary {
                        op: *op,
                        left: lhs,
                        right: rhs,
                    }
                };
                self.assign_temp(expr.ty.clone(), rvalue, span)
            }
            MirExprKind::Call { callee, args } => {
                if let Some(result) = self.lower_time_call(expr, callee, args) {
                    return result;
                }
                let arg_exprs: Vec<&MirExpr> = args.iter().map(|arg| &arg.expr).collect();
                // A receiver that the call changes.
                let mut receiver_place: Option<(&MirExpr, MirPlace)> = None;
                let (mut callee_name, mut lowered_args) = match callee {
                    MirCallee::Function(id) => {
                        let name = self
                            .ctx
                            .fn_names
                            .get(id.0)
                            .cloned()
                            .unwrap_or_else(|| format!("fn#{}", id.0));
                        (name, Vec::with_capacity(args.len()))
                    }
                    MirCallee::ImportedFunction { module, name } => {
                        let callee = if self.ctx.native_tasks
                            && let Some(module) = module.strip_prefix(avocet_ffi::PY_MODULE_PREFIX)
                        {
                            format!("py.__call${module}${name}")
                        } else {
                            format!("{module}.{name}")
                        };
                        (callee, Vec::with_capacity(args.len()))
                    }
                    MirCallee::Method {
                        receiver,
                        method,
                        is_mut_self,
                    } => {
                        let recv_op = if *is_mut_self {
                            let place = self.lower_update_place(receiver, true, &arg_exprs);
                            receiver_place = Some((&**receiver, place.clone()));
                            MirOperand::Place(place)
                        } else if evaluation_order::changes_receiver(receiver, method, *is_mut_self)
                        {
                            self.lower_expr(receiver)
                        } else {
                            self.lower_operand(receiver, &arg_exprs)
                        };
                        let mut v = Vec::with_capacity(args.len() + 1);
                        v.push(MirCfgArg {
                            operand: recv_op,
                            pass_by_mut: *is_mut_self,
                        });
                        let imported_type = receiver.ty.named_type_name().filter(|name| {
                            self.ctx.imported_structs.iter().any(|s| s.name == *name)
                                || self.ctx.imported_enums.iter().any(|e| e.name == *name)
                        });
                        let callee = if method == "$numeric_clamp" {
                            format!("$numeric_clamp:{}", receiver.ty)
                        } else {
                            match imported_type {
                                Some(name) => format!("{name}::{method}"),
                                None => format!(".{method}"),
                            }
                        };
                        if receiver.ty.named_type_name() == Some("TaskScope") && method == "cancel"
                        {
                            ("task.__cancel".to_string(), v)
                        } else {
                            (callee, v)
                        }
                    }
                    MirCallee::BuiltinCast(ty) => (ty.to_string(), Vec::with_capacity(args.len())),
                    MirCallee::BuiltinFloatUnary(op, receiver) => {
                        let ty = receiver.ty.to_string();
                        let operand = self.lower_operand(receiver, &arg_exprs);
                        (
                            format!("$numeric_{}:{ty}", op.name()),
                            vec![MirCfgArg {
                                operand,
                                pass_by_mut: false,
                            }],
                        )
                    }
                    MirCallee::BuiltinFloatMinMax { receiver, is_max } => {
                        let ty = receiver.ty.to_string();
                        let operand = self.lower_operand(receiver, &arg_exprs);
                        (
                            format!("$numeric_{}:{ty}", if *is_max { "max" } else { "min" }),
                            vec![MirCfgArg {
                                operand,
                                pass_by_mut: false,
                            }],
                        )
                    }
                    MirCallee::BuiltinPrint { newline } => (
                        if *newline { "$println" } else { "$print" }.into(),
                        Vec::with_capacity(args.len()),
                    ),
                    MirCallee::BuiltinOk => ("Ok".to_string(), Vec::with_capacity(args.len())),
                    MirCallee::BuiltinErr => ("Err".to_string(), Vec::with_capacity(args.len())),
                    MirCallee::BuiltinSome => ("Some".to_string(), Vec::with_capacity(args.len())),
                    MirCallee::Dynamic(inner) => {
                        if let MirExprKind::Field { base, field } = &inner.kind
                            && field == "__list_move"
                        {
                            let recv = self.lower_expr(base);
                            (
                                ".__list_move".to_string(),
                                vec![MirCfgArg {
                                    operand: recv,
                                    pass_by_mut: false,
                                }],
                            )
                        } else if let MirExprKind::Field {
                            base: recv,
                            field: method,
                        } = &inner.kind
                            && matches!(recv.ty, Ty::List(_))
                            && matches!(
                                method.as_str(),
                                "push" | "insert" | "__pop" | "__remove" | "clear"
                            )
                        {
                            let recv_place = self.lower_update_place(recv, true, &arg_exprs);
                            receiver_place = Some((&**recv, recv_place.clone()));
                            (
                                format!("{recv_place}.{method}"),
                                Vec::with_capacity(args.len()),
                            )
                        } else {
                            if self.ctx.native_tasks
                                && matches!(inner.ty, Ty::Fn { .. })
                                && !matches!(inner.kind, MirExprKind::EnumVariant { .. })
                            {
                                let op = self.lower_operand(inner, &arg_exprs);
                                (
                                    "value.__invoke".into(),
                                    vec![MirCfgArg {
                                        operand: op,
                                        pass_by_mut: false,
                                    }],
                                )
                            } else {
                                // A built-in method keeps its receiver in the callee.
                                let op = match &inner.kind {
                                    MirExprKind::Field { base, field }
                                        if !evaluation_order::changes_receiver(
                                            base, field, false,
                                        ) =>
                                    {
                                        let receiver = if self.ctx.native_tasks
                                            && Self::expr_has_map_index(base, true)
                                        {
                                            self.lower_operand(base, &arg_exprs)
                                        } else {
                                            MirOperand::Place(self.lower_place(base, &arg_exprs))
                                        };
                                        let receiver = self.keep_value(receiver, base, &arg_exprs);
                                        format!("{receiver}.{field}")
                                    }
                                    _ => self.lower_expr(inner).to_string(),
                                };
                                (op, Vec::with_capacity(args.len()))
                            }
                        }
                    }
                };
                let foreign = avocet_ffi::is_foreign_callee(&callee_name);
                // What the call itself updates while it runs.
                let updated: Vec<&MirExpr> = match callee {
                    MirCallee::Method {
                        receiver,
                        is_mut_self: true,
                        ..
                    } => Some(&**receiver),
                    _ => None,
                }
                .into_iter()
                .chain(
                    args.iter()
                        .filter(|arg| arg.pass_by_mut)
                        .map(|arg| &arg.expr),
                )
                .collect();
                // Fields and elements passed by `mut`: by address, or through a temporary.
                let mut by_address: Vec<(&MirExpr, MirPlace)> = Vec::new();
                let mut by_temp: Vec<(&MirExpr, MirPlace, TempId)> = Vec::new();
                for (i, arg) in args.iter().enumerate() {
                    let op = match &arg.expr.kind {
                        MirExprKind::Call {
                            callee:
                                MirCallee::Method {
                                    receiver, method, ..
                                },
                            args,
                        } if foreign
                            && method == "as_c_str"
                            && receiver.ty == Ty::Str
                            && args.is_empty() =>
                        {
                            // Carry the string that was evaluated, even if a later argument
                            // reassigns its source. The foreign emitter derives the pointer.
                            let owner = self.lower_expr(receiver);
                            if matches!(owner, MirOperand::ConstStr(_)) {
                                owner
                            } else {
                                self.assign_temp(Ty::Str, MirRvalue::Use(owner), arg.expr.span)
                            }
                        }
                        // Exclusive access lets a call update a field or element in place. A
                        // scalar may be stored narrower than its parameter, and a Map entry has
                        // no stable address: those go through a temporary that is stored back.
                        MirExprKind::Field { .. } | MirExprKind::Index { .. }
                            if arg.pass_by_mut && !foreign =>
                        {
                            let later = &arg_exprs[i + 1..];
                            let place = self.lower_mut_argument_place(&arg.expr, later);
                            if crate::needs_rc(&arg.expr.ty)
                                && !Self::expr_has_map_index(&arg.expr, true)
                            {
                                by_address.push((&arg.expr, place.clone()));
                                MirOperand::Place(place)
                            } else {
                                let temp = self.new_temp(arg.expr.ty.clone());
                                by_temp.push((&arg.expr, place, temp));
                                MirOperand::Place(MirPlace::Temp(temp))
                            }
                        }
                        // A `mut` argument is the variable itself, not its current value.
                        _ if arg.pass_by_mut => self.lower_expr(&arg.expr),
                        _ => {
                            let op = self.lower_operand(&arg.expr, &arg_exprs[i + 1..]);
                            match &op {
                                // `f(xs, xs)` (including foreign C calls with `mut [T]`): the
                                // callee borrows the value `xs` had, so it needs a reference of
                                // its own while the call updates `xs`.
                                MirOperand::Place(place)
                                    if !self.terminated
                                        && crate::needs_rc(&arg.expr.ty)
                                        && updated.iter().any(|target| {
                                            evaluation_order::reads_root(place, target)
                                        }) =>
                                {
                                    let read = MirRvalue::Use(op);
                                    self.assign_temp(arg.expr.ty.clone(), read, arg.expr.span)
                                }
                                _ => op,
                            }
                        }
                    };
                    lowered_args.push(MirCfgArg {
                        operand: op,
                        pass_by_mut: arg.pass_by_mut,
                    });
                }

                // Every argument has run: the call now reads what each place holds.
                let mut changed_receiver = None;
                if let Some((expr, place)) = receiver_place {
                    let in_map = Self::expr_has_map_index(expr, true);
                    let (place, writebacks) = self.stage_map_entries(expr, place, true);
                    match callee {
                        _ if !in_map => {}
                        // A built-in method keeps its receiver in the callee.
                        MirCallee::Dynamic(inner) => {
                            if let MirExprKind::Field { field, .. } = &inner.kind {
                                callee_name = format!("{place}.{field}");
                            }
                        }
                        _ => lowered_args[0].operand = MirOperand::Place(place.clone()),
                    }
                    changed_receiver = Some((expr, place, writebacks));
                }
                for (expr, place, temp) in &by_temp {
                    let (source, _) = self.stage_map_entries(expr, place.clone(), true);
                    self.push_inst(MirInst::Assign {
                        place: MirPlace::Temp(*temp),
                        rvalue: MirRvalue::Use(MirOperand::Place(source)),
                        span: expr.span,
                    });
                }

                // RFC-0004 rule 1: pin every heap buffer handed to a foreign call for exactly
                // the duration of the call.
                let pins = if foreign {
                    self.foreign_call_pin_targets(&lowered_args)
                } else {
                    Vec::new()
                };
                for (place, ty) in &pins {
                    self.push_inst(MirInst::FfiPin {
                        place: place.clone(),
                        ty: ty.clone(),
                        callee: callee_name.clone(),
                    });
                }

                // Remember `s.as_c_str()` temps so a later foreign call pins the source `str`.
                let cstr_source = match (callee, lowered_args.first()) {
                    (
                        MirCallee::Method { method, .. },
                        Some(MirCfgArg {
                            operand: MirOperand::Place(recv),
                            ..
                        }),
                    ) if method == "as_c_str" => Some(recv.clone()),
                    _ => None,
                };

                if callee_name.starts_with("task.__spawn$")
                    || callee_name.starts_with("task.__timeout$")
                {
                    for (arg, param) in lowered_args.iter().zip(args).skip(1) {
                        if crate::needs_rc(&param.expr.ty)
                            && let MirOperand::Place(place) = &arg.operand
                        {
                            self.push_inst(MirInst::PromoteAtomic {
                                place: place.clone(),
                                ty: param.expr.ty.clone(),
                                promote_fn: crate::promote_fn_name_for_ty(&param.expr.ty),
                            });
                        }
                    }
                }
                if callee_name == ".__list_move" {
                    let [dst, dst_index, src, src_index, merge @ ..] = lowered_args.as_slice()
                    else {
                        unreachable!("list move has receiver and three arguments")
                    };
                    let (MirOperand::Place(dst), MirOperand::Place(src)) =
                        (&dst.operand, &src.operand)
                    else {
                        unreachable!("sort work lists are places")
                    };
                    let sort = MergeLocals::from_operands([dst, src], &dst_index.operand, merge);
                    if let Some(sort) = sort
                        && !self.merge_sorts.contains(&sort)
                    {
                        self.merge_sorts.push(sort);
                    }
                    self.push_inst(MirInst::ListMove {
                        dst: dst.clone(),
                        dst_index: dst_index.operand.clone(),
                        src: src.clone(),
                        src_index: src_index.operand.clone(),
                        site: {
                            let pos = self.ctx.source.line_col(expr.span.start);
                            (pos.line as u32, pos.col as u32)
                        },
                        in_bounds: false,
                        span: expr.span,
                    });
                    return MirOperand::ConstUnit;
                }
                if callee_name == "std.par.zip_map"
                    && let [a, b, ..] = args.as_slice()
                {
                    let types = [&a.expr.ty, &b.expr.ty];
                    self.check_equal_lengths(&lowered_args, types, expr.span);
                }
                if let MirCallee::Method {
                    receiver, method, ..
                } = callee
                    && method == crate::par_kernel::CHECK_EQUAL_LENGTHS
                    && let [other] = args.as_slice()
                {
                    let types = [&receiver.ty, &other.expr.ty];
                    self.check_equal_lengths(&lowered_args, types, expr.span);
                    return MirOperand::ConstUnit;
                }
                // `ensures result.len == items.len` of `map`, and of `zip_map` for its first list.
                let same_length = matches!(callee_name.as_str(), "std.par.map" | "std.par.zip_map")
                    .then(|| lowered_args.first().map(|arg| arg.operand.clone()))
                    .flatten();
                // Keep the concrete JSON type before the native ABI widens small integers.
                let json_ty = match (callee_name.as_str(), &expr.ty) {
                    ("std.json.encode", _) => Some(&args[0].expr.ty),
                    ("std.json.decode" | "std.http.get_json", Ty::Result { ok, .. }) => {
                        Some(ok.as_ref())
                    }
                    _ => None,
                };
                let rvalue = if let MirCallee::BuiltinCast(target) = callee {
                    let [arg] = lowered_args.as_slice() else {
                        return MirOperand::ConstUnit;
                    };
                    MirRvalue::NumericConvert {
                        target: target.clone(),
                        operand: arg.operand.clone(),
                    }
                } else if let MirCallee::BuiltinFloatUnary(op, _) = callee {
                    let [operand] = lowered_args.as_slice() else {
                        return MirOperand::ConstUnit;
                    };
                    MirRvalue::FloatUnary {
                        op: *op,
                        operand: operand.operand.clone(),
                    }
                } else if callee_name.starts_with("$numeric_min:")
                    || callee_name.starts_with("$numeric_max:")
                {
                    let [left, right] = lowered_args.as_slice() else {
                        return MirOperand::ConstUnit;
                    };
                    MirRvalue::FloatMinMax {
                        is_max: callee_name.starts_with("$numeric_max:"),
                        left: left.operand.clone(),
                        right: right.operand.clone(),
                    }
                } else {
                    MirRvalue::Call {
                        callee: if let Some(ty) = json_ty {
                            format!(
                                "{callee_name}${}",
                                serde_json::to_string(ty).expect("serializable MIR type")
                            )
                        } else {
                            callee_name.clone()
                        },
                        args: lowered_args,
                    }
                };
                let result = if expr.ty == Ty::Unit {
                    self.push_inst(MirInst::Eval {
                        rvalue,
                        span: expr.span,
                    });
                    MirOperand::ConstUnit
                } else {
                    self.assign_temp(expr.ty.clone(), rvalue, expr.span)
                };
                if let (Some(source), MirOperand::Place(list)) = (&same_length, &result) {
                    self.record_length(list, source);
                }

                if matches!(
                    callee_name.as_str(),
                    "std.json.decode" | "std.http.get_json"
                ) {
                    self.check_decoded_json(&result, &expr.ty, expr.span);
                }
                if let (Some(src), MirOperand::Place(MirPlace::Temp(t))) = (cstr_source, &result) {
                    self.cstr_pin_sources.insert(*t, src);
                }
                for (place, ty) in pins.into_iter().rev() {
                    self.push_inst(MirInst::FfiUnpin {
                        place,
                        ty,
                        callee: callee_name.clone(),
                    });
                }
                if callee_name == "task.sleep_ms" {
                    self.emit_cancellation_checkpoint(expr.span);
                }
                if let Some((expr, place, writebacks)) = changed_receiver {
                    self.finish_update(expr, &place, writebacks);
                }
                // Map entries are read again, so that two arguments inside one entry both keep
                // their update.
                for (expr, place, temp) in by_temp {
                    let (target, writebacks) = self.stage_map_entries(expr, place, false);
                    self.push_inst(MirInst::Assign {
                        place: target.clone(),
                        rvalue: MirRvalue::Use(MirOperand::Place(MirPlace::Temp(temp))),
                        span: expr.span,
                    });
                    self.finish_update(expr, &target, writebacks);
                }
                for (expr, place) in by_address {
                    self.finish_update(expr, &place, Vec::new());
                }
                result
            }
            MirExprKind::Field { base, field } => {
                if let Some(place) = self.map_item_field(base, field) {
                    return MirOperand::Place(place);
                }
                // Any read through a Map lookup (`m[k].field`, `m[k].len`) must lower the Map
                // lookup via `lower_expr` (`value.__map_get`) into an owned temporary so Perceus
                // releases the owned Map copy and both Cranelift and MLIR/LLVM use `map_get`.
                let base_place = if (self.ctx.native_tasks && Self::expr_has_map_index(base, true))
                    || evaluation_order::index_changes_base(base)
                {
                    let place = self.lower_value_place(base);
                    if self.terminated {
                        return MirOperand::ConstUnit;
                    }
                    place
                } else {
                    self.lower_place(base, &[])
                };
                MirOperand::Place(MirPlace::Field {
                    base: Box::new(base_place),
                    field: field.clone(),
                })
            }
            MirExprKind::Index { base, index } => {
                if self.ctx.native_tasks && matches!(base.ty, Ty::Map { .. }) {
                    let base = self.lower_operand(base, &[&**index]);
                    let index = self.lower_expr(index);
                    return self.assign_temp(
                        expr.ty.clone(),
                        MirRvalue::Call {
                            callee: "value.__map_get".into(),
                            args: [base, index]
                                .into_iter()
                                .map(|operand| MirCfgArg {
                                    operand,
                                    pass_by_mut: false,
                                })
                                .collect(),
                        },
                        expr.span,
                    );
                }
                // Evaluate and keep the list receiver before a nontrivial index expression.
                // This preserves receiver-before-index order even when the index calls a
                // function that can mutate an alias of the list. The temp is an owned handle;
                // it does not make the list unique or copy its elements.
                let complex_index = (matches!(base.ty, Ty::List(_))
                    && (!matches!(index.kind, MirExprKind::Local(_) | MirExprKind::IntLit(_))
                        || (self.ctx.native_tasks && Self::expr_has_map_index(base, true))))
                    || evaluation_order::changes_root(index, base);
                let base_place = if complex_index {
                    let operand = self.lower_expr(base);
                    if self.terminated {
                        return MirOperand::ConstUnit;
                    }
                    let operand = match operand {
                        MirOperand::Place(MirPlace::Temp(_)) => operand,
                        other => {
                            self.assign_temp(base.ty.clone(), MirRvalue::Use(other), base.span)
                        }
                    };
                    let MirOperand::Place(place) = operand else {
                        unreachable!("a list expression is stored in a CFG place")
                    };
                    place
                } else {
                    self.lower_place(base, &[&**index])
                };
                let raw_idx = self.lower_expr(index);
                if self.terminated {
                    return MirOperand::ConstUnit;
                }
                let idx_op = self.materialize_index_operand(&base.ty, index, raw_idx);
                let read = MirOperand::Place(MirPlace::Index {
                    base: Box::new(base_place),
                    index: Box::new(idx_op),
                    site: self.index_site(base, index),
                });
                if matches!(base.ty, Ty::List(_)) && !index_place {
                    self.assign_temp(expr.ty.clone(), MirRvalue::Use(read), expr.span)
                } else {
                    read
                }
            }
            MirExprKind::Try(inner) => {
                let scrutinee = self.lower_expr(inner);
                if self.terminated {
                    return MirOperand::ConstUnit;
                }
                let scrutinee = self.tested_operand(scrutinee, inner);
                let ok_bb = self.new_block("try.ok");
                let err_bb = self.new_block("try.err");
                self.set_terminator(MirTerminator::SwitchTry {
                    scrutinee: scrutinee.clone(),
                    ok_bb,
                    err_bb,
                });

                // Early-return error/none path: unwind all active `defer`s in LIFO order
                // and verify `ensures` before returning!
                self.switch_to(err_bb);
                self.emit_function_return(
                    Some(MirRvalue::PropagateTry(scrutinee.clone())),
                    expr.span,
                );

                // Happy path: unwrap value and continue execution
                self.switch_to(ok_bb);
                self.assign_temp(expr.ty.clone(), MirRvalue::UnwrapTry(scrutinee), expr.span)
            }
            // A clause takes the entry value as an argument (see `contracts`).
            MirExprKind::Old { inner, .. } => self.lower_expr(inner),
            MirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let cond_op = self.lower_expr(condition);
                if self.terminated {
                    return MirOperand::ConstUnit;
                }
                let result_tmp = if expr.ty != Ty::Unit {
                    Some(self.new_temp(expr.ty.clone()))
                } else {
                    None
                };
                let then_bb = self.new_block("if.then");
                let else_bb = self.new_block("if.else");
                let merge_bb = self.new_block("if.merge");

                self.set_terminator(MirTerminator::SwitchBool {
                    cond: cond_op,
                    then_bb,
                    else_bb,
                });

                // Then branch
                self.switch_to(then_bb);
                let then_val = self.lower_scoped_block(then_branch);
                let then_fell_through = !self.terminated;
                if then_fell_through {
                    if let (Some(tmp), Some(val)) = (result_tmp, then_val) {
                        self.push_inst(MirInst::Assign {
                            place: MirPlace::Temp(tmp),
                            rvalue: MirRvalue::Use(val),
                            span: then_branch.span,
                        });
                    }
                    self.set_terminator(MirTerminator::Goto { target: merge_bb });
                }

                // Else branch
                self.switch_to(else_bb);
                let else_val = else_branch.as_deref().map(|e| self.lower_expr(e));
                let else_fell_through = !self.terminated;
                if else_fell_through {
                    if let (Some(tmp), Some(val)) = (result_tmp, else_val) {
                        self.push_inst(MirInst::Assign {
                            place: MirPlace::Temp(tmp),
                            rvalue: MirRvalue::Use(val),
                            span: expr.span,
                        });
                    }
                    self.set_terminator(MirTerminator::Goto { target: merge_bb });
                }

                // Merge block
                self.switch_to(merge_bb);
                if !then_fell_through && !else_fell_through {
                    self.set_terminator(MirTerminator::Unreachable);
                    return MirOperand::ConstUnit;
                }
                result_tmp.map_or(MirOperand::ConstUnit, |t| {
                    MirOperand::Place(MirPlace::Temp(t))
                })
            }
            // Patterns over literals, optionals, `Result`s and enum variants lower to an
            // explicit test chain whose bindings are real assignments, so ownership passes and
            // native emitters see every read of the scrutinee.
            MirExprKind::Match { scrutinee, arms }
                if arms
                    .iter()
                    .all(|arm| self.pattern_lowerable(&arm.pattern, &scrutinee.ty)) =>
            {
                // Each arm tests the same value, also after a guard changed its variable.
                let guards: Vec<&MirExpr> =
                    arms.iter().filter_map(|arm| arm.guard.as_ref()).collect();
                let scr_op = self.lower_operand(scrutinee, &guards);
                if self.terminated {
                    return MirOperand::ConstUnit;
                }
                let scr_op = self.tested_operand(scr_op, scrutinee);
                let scr_op = if matches!(scrutinee.ty, Ty::Tuple(_))
                    && !matches!(scr_op, MirOperand::Place(_))
                {
                    self.assign_temp(scrutinee.ty.clone(), MirRvalue::Use(scr_op), scrutinee.span)
                } else {
                    scr_op
                };
                let result_tmp = (expr.ty != Ty::Unit).then(|| self.new_temp(expr.ty.clone()));
                let merge_bb = self.new_block("match.merge");
                let mut any_fell_through = false;
                for (i, arm) in arms.iter().enumerate() {
                    let next_bb = self.new_block(format!("match.arm{i}.next"));
                    self.lower_pattern_test(
                        &arm.pattern,
                        &scr_op,
                        &scrutinee.ty,
                        next_bb,
                        arm.span,
                    );
                    self.push_scope();
                    self.lower_pattern_bindings(&arm.pattern, &scr_op, &scrutinee.ty, arm.span);
                    if let Some(guard) = &arm.guard {
                        let guard_op = self.lower_expr(guard);
                        if !self.terminated {
                            let body_bb = self.new_block(format!("match.arm{i}.body"));
                            let miss = self.new_block("match.guard_miss");
                            self.set_terminator(MirTerminator::SwitchBool {
                                cond: guard_op,
                                then_bb: body_bb,
                                else_bb: miss,
                            });
                            self.switch_to(miss);
                            self.emit_exit_to(self.scopes.len() - 1);
                            self.set_terminator(MirTerminator::Goto { target: next_bb });
                            self.switch_to(body_bb);
                        }
                    }
                    let val = self.lower_expr(&arm.body);
                    self.pop_scope_normal();
                    if !self.terminated {
                        any_fell_through = true;
                        if let Some(tmp) = result_tmp {
                            self.push_inst(MirInst::Assign {
                                place: MirPlace::Temp(tmp),
                                rvalue: MirRvalue::Use(val),
                                span: arm.span,
                            });
                        }
                        self.set_terminator(MirTerminator::Goto { target: merge_bb });
                    }
                    self.switch_to(next_bb);
                }
                // The checker proved the match exhaustive.
                self.set_terminator(MirTerminator::Unreachable);
                self.switch_to(merge_bb);
                if !any_fell_through {
                    self.set_terminator(MirTerminator::Unreachable);
                    return MirOperand::ConstUnit;
                }
                result_tmp.map_or(MirOperand::ConstUnit, |t| {
                    MirOperand::Place(MirPlace::Temp(t))
                })
            }
            MirExprKind::Match { scrutinee, arms } => {
                // Each arm tests the same value, also after a guard changed its variable.
                let guards: Vec<&MirExpr> =
                    arms.iter().filter_map(|arm| arm.guard.as_ref()).collect();
                let scr_op = self.lower_operand(scrutinee, &guards);
                if self.terminated {
                    return MirOperand::ConstUnit;
                }
                let scr_op = self.tested_operand(scr_op, scrutinee);
                let result_tmp = if expr.ty != Ty::Unit {
                    Some(self.new_temp(expr.ty.clone()))
                } else {
                    None
                };
                let merge_bb = self.new_block("match.merge");
                let mut arm_targets = Vec::with_capacity(arms.len());
                let mut arm_bbs = Vec::with_capacity(arms.len());
                let mut otherwise_bb = None;

                for (i, arm) in arms.iter().enumerate() {
                    let bb = self.new_block(format!("match.arm{i}"));
                    arm_bbs.push(bb);
                    let pat_label = format_pattern_label(&arm.pattern, self.locals);
                    if arm.guard.is_none()
                        && matches!(
                            arm.pattern.kind,
                            HirPatternKind::Wildcard | HirPatternKind::Binding(_)
                        )
                        && otherwise_bb.is_none()
                    {
                        otherwise_bb = Some(bb);
                    } else {
                        arm_targets.push((pat_label, bb));
                    }
                }

                self.set_terminator(MirTerminator::SwitchMatch {
                    scrutinee: scr_op,
                    arms: arm_targets,
                    otherwise: otherwise_bb,
                });

                let mut any_fell_through = false;
                for (i, arm) in arms.iter().enumerate() {
                    let bb = arm_bbs[i];
                    self.switch_to(bb);
                    if let Some(guard) = &arm.guard {
                        let guard_op = self.lower_expr(guard);
                        if !self.terminated {
                            let body_bb = self.new_block(format!("match.arm{i}.body"));
                            let next_bb = arm_bbs.get(i + 1).copied().unwrap_or(merge_bb);
                            self.set_terminator(MirTerminator::SwitchBool {
                                cond: guard_op,
                                then_bb: body_bb,
                                else_bb: next_bb,
                            });
                            self.switch_to(body_bb);
                        }
                    }
                    self.push_scope();
                    let val = self.lower_expr(&arm.body);
                    self.pop_scope_normal();
                    if !self.terminated {
                        any_fell_through = true;
                        if let Some(tmp) = result_tmp {
                            self.push_inst(MirInst::Assign {
                                place: MirPlace::Temp(tmp),
                                rvalue: MirRvalue::Use(val),
                                span: arm.span,
                            });
                        }
                        self.set_terminator(MirTerminator::Goto { target: merge_bb });
                    }
                }

                self.switch_to(merge_bb);
                if !any_fell_through {
                    self.set_terminator(MirTerminator::Unreachable);
                    return MirOperand::ConstUnit;
                }
                result_tmp.map_or(MirOperand::ConstUnit, |t| {
                    MirOperand::Place(MirPlace::Temp(t))
                })
            }
            MirExprKind::Block(block) if block.ends_return => self.lower_call_body(block, &expr.ty),
            MirExprKind::Block(block) => self
                .lower_scoped_block(block)
                .unwrap_or(MirOperand::ConstUnit),
            MirExprKind::AsyncBlock(block) => {
                let raw = format!("{} stmts", block.stmts.len());
                self.assign_temp(expr.ty.clone(), MirRvalue::AsyncSpawn(raw), expr.span)
            }
            MirExprKind::Error => MirOperand::ConstUnit,
        }
    }

    /// Match the fields selected by a pattern to their positions in the enum payload.
    fn pattern_variant_layout<'p>(
        &self,
        pattern: &'p HirPatternKind,
        ty: &Ty,
    ) -> Option<(i64, PatternPayload<'p>)> {
        let (enum_name, variant) = match pattern {
            HirPatternKind::EnumVariant {
                enum_name, variant, ..
            }
            | HirPatternKind::StructVariant {
                enum_name, variant, ..
            } => (enum_name, variant),
            _ => return None,
        };
        if ty.named_type_name()? != enum_name {
            return None;
        }
        let def = self
            .ctx
            .enums
            .iter()
            .chain(self.ctx.imported_enums)
            .find(|e| e.name == enum_name.as_str())?;
        let subst: HashMap<String, Ty> = if def.generic_params.is_empty() {
            HashMap::new()
        } else {
            match ty {
                Ty::Named { name, args }
                    if name == enum_name && args.len() == def.generic_params.len() =>
                {
                    def.generic_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect()
                }
                _ => return None,
            }
        };
        let (tag, v) = def
            .variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.name == variant.as_str())?;
        let fields = match (&v.kind, pattern) {
            (avocet_hir::HirEnumVariantKind::Unit, HirPatternKind::EnumVariant { args, .. })
                if args.is_empty() =>
            {
                Vec::new()
            }
            (
                avocet_hir::HirEnumVariantKind::Tuple(tys),
                HirPatternKind::EnumVariant { args, .. },
            ) if tys.len() == args.len() => args
                .iter()
                .zip(tys)
                .enumerate()
                .map(|(index, (pat, ty))| (index, pat, ty.substitute(&subst)))
                .collect(),
            (
                avocet_hir::HirEnumVariantKind::Struct(fields),
                HirPatternKind::StructVariant {
                    fields: patterns, ..
                },
            ) => patterns
                .iter()
                .map(|(name, pat)| {
                    let (index, field) = fields
                        .iter()
                        .enumerate()
                        .find(|(_, field)| &field.name == name)?;
                    Some((index, pat, field.ty.substitute(&subst)))
                })
                .collect::<Option<Vec<_>>>()?,
            _ => return None,
        };
        Some((tag as i64, fields))
    }

    /// Whether `pat`, matched against a value of type `ty`, can be lowered to an explicit test.
    fn pattern_lowerable(&self, pat: &HirPattern, ty: &Ty) -> bool {
        match (&pat.kind, ty) {
            (HirPatternKind::Wildcard | HirPatternKind::Binding(_), _)
            | (HirPatternKind::FloatLit(_), Ty::F64 | Ty::F32)
            | (HirPatternKind::BoolLit(_), Ty::Bool)
            | (HirPatternKind::StringLit(_), Ty::Str)
            | (HirPatternKind::NoneLit, Ty::Optional(_)) => true,
            // Every integer width: a narrow value compares with the literal like `x == 1`.
            (HirPatternKind::IntLit(_), ty) if ty.is_int() => true,
            (HirPatternKind::Tuple(items), Ty::Tuple(types)) => {
                items.len() == types.len()
                    && items
                        .iter()
                        .zip(types)
                        .all(|(pat, ty)| self.pattern_lowerable(pat, ty))
            }
            (HirPatternKind::Some(inner), Ty::Optional(inner_ty)) => {
                self.pattern_lowerable(inner, inner_ty)
            }
            (HirPatternKind::Ok(inner), Ty::Result { ok, .. }) => self.pattern_lowerable(inner, ok),
            (HirPatternKind::Err(inner), Ty::Result { err, .. }) => {
                self.pattern_lowerable(inner, err)
            }
            (
                pat @ (HirPatternKind::EnumVariant { .. } | HirPatternKind::StructVariant { .. }),
                _,
            ) => self
                .pattern_variant_layout(pat, ty)
                .is_some_and(|(_, fields)| {
                    fields
                        .iter()
                        .all(|(_, pat, ty)| self.pattern_lowerable(pat, ty))
                }),
            _ => false,
        }
    }

    /// A block that only jumps to `target`, so a failed test leaves through a block with a
    /// single predecessor (where Perceus releases values that are dead on that path).
    fn miss_block(&mut self, target: BlockId) -> BlockId {
        let miss = self.new_block("match.miss");
        self.blocks[miss.0].terminator = MirTerminator::Goto { target };
        miss
    }

    /// Emits the tests of `pat` against `value`, continuing in a block reached only on a match
    /// and branching to `fail` otherwise. Requires [`Self::pattern_lowerable`].
    fn lower_pattern_test(
        &mut self,
        pat: &HirPattern,
        value: &MirOperand,
        ty: &Ty,
        fail: BlockId,
        span: ByteSpan,
    ) {
        if self.terminated {
            return;
        }
        let literal = match &pat.kind {
            HirPatternKind::IntLit(raw) if *ty == Ty::U64 => {
                Some(MirOperand::ConstU64(raw.clone()))
            }
            HirPatternKind::IntLit(raw) => Some(MirOperand::ConstInt(raw.clone())),
            HirPatternKind::FloatLit(raw) if *ty == Ty::F32 => {
                Some(MirOperand::ConstFloat32(raw.clone()))
            }
            HirPatternKind::FloatLit(raw) => Some(MirOperand::ConstFloat(raw.clone())),
            HirPatternKind::BoolLit(b) => Some(MirOperand::ConstBool(*b)),
            HirPatternKind::StringLit(text) => Some(MirOperand::ConstStr(text.clone())),
            _ => None,
        };
        if let Some(literal) = literal {
            let cond = self.assign_temp(
                Ty::Bool,
                MirRvalue::Binary {
                    op: BinaryOp::Eq,
                    left: value.clone(),
                    right: literal,
                },
                span,
            );
            self.branch_on(cond, fail);
            return;
        }
        let (present, payload) = match (&pat.kind, ty) {
            (HirPatternKind::Tuple(items), Ty::Tuple(types)) => {
                let MirOperand::Place(tuple) = value else {
                    unreachable!("tuple scrutinee has a place")
                };
                for (index, (pat, ty)) in items.iter().zip(types).enumerate() {
                    let field = MirOperand::Place(MirPlace::Field {
                        base: Box::new(tuple.clone()),
                        field: index.to_string(),
                    });
                    self.lower_pattern_test(pat, &field, ty, fail, span);
                }
                return;
            }
            (HirPatternKind::NoneLit, _) => (false, None),
            (HirPatternKind::Some(inner), Ty::Optional(inner_ty)) => {
                (true, Some((inner.as_ref(), inner_ty.as_ref().clone())))
            }
            (HirPatternKind::Ok(inner), Ty::Result { ok, .. }) => {
                (true, Some((inner.as_ref(), ok.as_ref().clone())))
            }
            (HirPatternKind::Err(inner), Ty::Result { err, .. }) => {
                (false, Some((inner.as_ref(), err.as_ref().clone())))
            }
            (
                pat @ (HirPatternKind::EnumVariant { .. } | HirPatternKind::StructVariant { .. }),
                _,
            ) => {
                let Some((tag, fields)) = self.pattern_variant_layout(pat, ty) else {
                    return;
                };
                let tag_v = self.assign_temp(Ty::I64, MirRvalue::VariantTag(value.clone()), span);
                let cond = self.assign_temp(
                    Ty::Bool,
                    MirRvalue::Binary {
                        op: BinaryOp::Eq,
                        left: tag_v,
                        right: MirOperand::ConstInt(tag.to_string()),
                    },
                    span,
                );
                self.branch_on(cond, fail);
                for (index, pat, ty) in fields {
                    self.lower_payload_test(pat, value, (tag as usize, index), &ty, fail, span);
                }
                return;
            }
            _ => return,
        };
        // `SwitchTry` takes its `ok` edge for `Some`/`Ok` and its `err` edge for `none`/`Err`.
        let pass = self.new_block("match.case");
        let miss = self.miss_block(fail);
        let (ok_bb, err_bb) = if present { (pass, miss) } else { (miss, pass) };
        self.set_terminator(MirTerminator::SwitchTry {
            scrutinee: value.clone(),
            ok_bb,
            err_bb,
        });
        self.switch_to(pass);
        if let Some((inner, inner_ty)) = payload {
            let variant = usize::from(!matches!(pat.kind, HirPatternKind::Ok(_)));
            self.lower_payload_test(inner, value, (variant, 0), &inner_ty, fail, span);
        }
    }

    /// Continues in a fresh block when `cond` holds and leaves for `fail` otherwise.
    fn branch_on(&mut self, cond: MirOperand, fail: BlockId) {
        let pass = self.new_block("match.test");
        let miss = self.miss_block(fail);
        self.set_terminator(MirTerminator::SwitchBool {
            cond,
            then_bb: pass,
            else_bb: miss,
        });
        self.switch_to(pass);
    }

    fn lower_payload_test(
        &mut self,
        pat: &HirPattern,
        parent: &MirOperand,
        (variant, index): (usize, usize),
        ty: &Ty,
        fail: BlockId,
        span: ByteSpan,
    ) {
        if matches!(
            pat.kind,
            HirPatternKind::Wildcard | HirPatternKind::Binding(_)
        ) {
            return;
        }
        let payload = self.assign_temp(
            ty.clone(),
            MirRvalue::VariantField {
                operand: parent.clone(),
                variant,
                index,
            },
            span,
        );
        self.lower_pattern_test(pat, &payload, ty, fail, span);
    }

    /// Binds the variables of an already matched `pat`.
    fn lower_pattern_bindings(
        &mut self,
        pat: &HirPattern,
        value: &MirOperand,
        ty: &Ty,
        span: ByteSpan,
    ) {
        match (&pat.kind, ty) {
            (HirPatternKind::Binding(id), _) => {
                self.bind_pattern_local(*id, MirRvalue::Use(value.clone()), span);
            }
            (HirPatternKind::Tuple(items), Ty::Tuple(types)) => {
                let MirOperand::Place(tuple) = value else {
                    unreachable!("tuple scrutinee has a place")
                };
                for (index, (pat, ty)) in items.iter().zip(types).enumerate() {
                    let field = MirOperand::Place(MirPlace::Field {
                        base: Box::new(tuple.clone()),
                        field: index.to_string(),
                    });
                    self.lower_pattern_bindings(pat, &field, ty, span);
                }
            }
            (HirPatternKind::Some(inner), Ty::Optional(payload_ty))
            | (HirPatternKind::Ok(inner), Ty::Result { ok: payload_ty, .. })
            | (
                HirPatternKind::Err(inner),
                Ty::Result {
                    err: payload_ty, ..
                },
            ) => {
                let payload_ty = payload_ty.as_ref().clone();
                let variant = usize::from(!matches!(pat.kind, HirPatternKind::Ok(_)));
                self.lower_payload_bindings(inner, value, (variant, 0), &payload_ty, span);
            }
            (
                pat @ (HirPatternKind::EnumVariant { .. } | HirPatternKind::StructVariant { .. }),
                _,
            ) => {
                let Some((tag, fields)) = self.pattern_variant_layout(pat, ty) else {
                    return;
                };
                for (index, pat, ty) in fields {
                    self.lower_payload_bindings(pat, value, (tag as usize, index), &ty, span);
                }
            }
            _ => {}
        }
    }

    fn lower_payload_bindings(
        &mut self,
        pat: &HirPattern,
        parent: &MirOperand,
        (variant, index): (usize, usize),
        ty: &Ty,
        span: ByteSpan,
    ) {
        let field = MirRvalue::VariantField {
            operand: parent.clone(),
            variant,
            index,
        };
        match &pat.kind {
            HirPatternKind::Binding(id) => self.bind_pattern_local(*id, field, span),
            HirPatternKind::Some(_)
            | HirPatternKind::Ok(_)
            | HirPatternKind::Err(_)
            | HirPatternKind::Tuple(_)
            | HirPatternKind::EnumVariant { .. }
            | HirPatternKind::StructVariant { .. }
                if pattern_binds(pat) =>
            {
                let payload = self.assign_temp(ty.clone(), field, span);
                self.lower_pattern_bindings(pat, &payload, ty, span);
            }
            _ => {}
        }
    }

    fn bind_pattern_local(&mut self, id: LocalId, rvalue: MirRvalue, span: ByteSpan) {
        let name = self.local_name(id);
        // A borrowed payload binding (a generated equality function's, DESIGN-FE-003) reads
        // a part of a parameter that outlives it, so it owns no reference.
        if self
            .locals
            .get(id.0)
            .is_some_and(|l| l.borrowed && !l.is_mut)
        {
            self.borrowed_locals.insert(id);
        }
        self.push_inst(MirInst::StorageLive {
            local: id,
            name: name.clone(),
        });
        if let Some(scope) = self.scopes.last_mut() {
            scope.locals.push((id, name.clone()));
        }
        self.push_inst(MirInst::Assign {
            place: MirPlace::Local { id, name },
            rvalue,
            span,
        });
    }

    fn assign_temp(&mut self, ty: Ty, rvalue: MirRvalue, span: ByteSpan) -> MirOperand {
        let tmp = self.new_temp(ty);
        self.push_inst(MirInst::Assign {
            place: MirPlace::Temp(tmp),
            rvalue,
            span,
        });
        MirOperand::Place(MirPlace::Temp(tmp))
    }

    fn local_name(&self, id: LocalId) -> String {
        self.local_names
            .get(id.0)
            .cloned()
            .unwrap_or_else(|| format!("_local{}", id.0))
    }

    fn place_ty(&self, place: &MirPlace) -> Option<Ty> {
        match place {
            MirPlace::Local { id, .. } => self.locals.get(id.0).map(|l| l.ty.clone()),
            MirPlace::Temp(t) => self.temps.get(t.0).map(|t| t.ty.clone()),
            _ => None,
        }
    }

    /// Collects the Perceus-managed buffers a foreign call can observe: RC-typed arguments
    /// (`[f32]`, `str`, structs) and the source `str` of every `s.as_c_str()` argument.
    fn foreign_call_pin_targets(&self, args: &[MirCfgArg]) -> Vec<(MirPlace, Ty)> {
        let mut out: Vec<(MirPlace, Ty)> = Vec::new();
        for arg in args {
            let MirOperand::Place(place) = &arg.operand else {
                continue;
            };
            let target = match place {
                MirPlace::Temp(t) => self.cstr_pin_sources.get(t).cloned().or_else(|| {
                    self.place_ty(place)
                        .filter(crate::perceus::needs_rc)
                        .map(|_| place.clone())
                }),
                MirPlace::Local { .. } => self
                    .place_ty(place)
                    .filter(crate::perceus::needs_rc)
                    .map(|_| place.clone()),
                _ => None,
            };
            if let Some(target) = target
                && let Some(ty) = self.place_ty(&target)
                && crate::perceus::needs_rc(&ty)
                && !matches!(ty, Ty::Fn { .. })
                // C receives a copy of a by-value struct in its own layout, never the record.
                && !matches!(&ty, Ty::Named { name, .. } if name.starts_with(avocet_ffi::C_MODULE_PREFIX))
                && !out.iter().any(|(p, _)| *p == target)
            {
                out.push((target, ty));
            }
        }
        out
    }
}

pub(crate) fn strip_contract_keyword(raw: &str, keyword: &str) -> String {
    raw.trim()
        .strip_prefix(keyword)
        .map_or_else(|| raw.trim().to_string(), |rest| rest.trim().to_string())
}

/// Whether `pat` introduces any variable.
/// A list `for` pattern that `lower_list_for` binds: a name, `_`, or a tuple of names
/// and `_` over a list of tuples.
fn simple_for_pattern(pattern: &HirPattern) -> bool {
    match &pattern.kind {
        HirPatternKind::Binding(_) | HirPatternKind::Wildcard => true,
        HirPatternKind::Tuple(items) => items.iter().all(|p| {
            matches!(
                p.kind,
                HirPatternKind::Binding(_) | HirPatternKind::Wildcard
            )
        }),
        _ => false,
    }
}

fn map_item_field_index(field: &str) -> Option<usize> {
    match field {
        "0" => Some(0),
        "1" => Some(1),
        _ => None,
    }
}

/// A whole entry need not be boxed when every use directly projects one of its fields.
fn map_item_projection_uses(body: &MirBlock, item: LocalId) -> Option<[bool; 2]> {
    let mut projected = [false; 2];
    let mut projected_bases = HashSet::new();
    let mut uses_whole_item = false;
    crate::visit_block_exprs(body, &mut |expr| match &expr.kind {
        MirExprKind::Field { base, field }
            if matches!(base.kind, MirExprKind::Local(id) if id == item)
                && let Some(index) = map_item_field_index(field) =>
        {
            projected[index] = true;
            projected_bases.insert(std::ptr::from_ref(base.as_ref()));
        }
        MirExprKind::Local(id) if *id == item => {
            uses_whole_item |= !projected_bases.contains(&std::ptr::from_ref(expr));
        }
        // A tree-only inline closure can capture the binding by name.
        MirExprKind::Lambda { .. } => uses_whole_item = true,
        _ => {}
    });
    (!uses_whole_item).then_some(projected)
}

fn map_iteration_call<const N: usize>(callee: &str, temps: [TempId; N]) -> MirRvalue {
    MirRvalue::Call {
        callee: callee.into(),
        args: temps
            .into_iter()
            .map(|id| MirCfgArg {
                operand: MirOperand::Place(MirPlace::Temp(id)),
                pass_by_mut: false,
            })
            .collect(),
    }
}

fn pattern_binds(pat: &HirPattern) -> bool {
    match &pat.kind {
        HirPatternKind::Binding(_) => true,
        HirPatternKind::Some(inner) | HirPatternKind::Ok(inner) | HirPatternKind::Err(inner) => {
            pattern_binds(inner)
        }
        HirPatternKind::EnumVariant { args, .. } => args.iter().any(pattern_binds),
        HirPatternKind::Tuple(items) => items.iter().any(pattern_binds),
        HirPatternKind::StructVariant { fields, .. } => {
            fields.iter().any(|(_, p)| pattern_binds(p))
        }
        _ => false,
    }
}

fn format_pattern_label(pat: &HirPattern, locals: &[LocalInfo]) -> String {
    match &pat.kind {
        HirPatternKind::Wildcard => "_".to_string(),
        HirPatternKind::Binding(id) => locals
            .get(id.0)
            .map_or_else(|| format!("_local{}", id.0), |l| l.name.clone()),
        HirPatternKind::IntLit(v) | HirPatternKind::FloatLit(v) => v.clone(),
        HirPatternKind::StringLit(s) => format!("{s:?}"),
        HirPatternKind::BoolLit(b) => b.to_string(),
        HirPatternKind::NoneLit => "none".to_string(),
        HirPatternKind::Some(inner) => format!("Some({})", format_pattern_label(inner, locals)),
        HirPatternKind::Ok(inner) => format!("Ok({})", format_pattern_label(inner, locals)),
        HirPatternKind::Err(inner) => format!("Err({})", format_pattern_label(inner, locals)),
        HirPatternKind::EnumVariant {
            enum_name,
            variant,
            args,
            ..
        } => {
            if args.is_empty() {
                format!("{enum_name}.{variant}")
            } else {
                let inner: Vec<String> = args
                    .iter()
                    .map(|p| format_pattern_label(p, locals))
                    .collect();
                format!("{enum_name}.{variant}({})", inner.join(", "))
            }
        }
        HirPatternKind::StructVariant {
            enum_name,
            variant,
            fields,
            ..
        } => {
            let inner: Vec<String> = fields
                .iter()
                .map(|(k, p)| format!("{k}: {}", format_pattern_label(p, locals)))
                .collect();
            format!("{enum_name}.{variant} {{ {} }}", inner.join(", "))
        }
        HirPatternKind::Tuple(elems) => {
            let inner: Vec<String> = elems
                .iter()
                .map(|p| format_pattern_label(p, locals))
                .collect();
            format!("({})", inner.join(", "))
        }
        HirPatternKind::Error => "<error>".to_string(),
    }
}

/// The name of the enum a variant expression of type `ty` (or a constructor returning it)
/// belongs to: the type's name, since an enum of another module carries that module's
/// `enum_id`; otherwise the local enum `enum_id` names.
fn enum_name_of(enums: &[HirEnum], enum_id: avocet_hir::EnumId, ty: &Ty) -> String {
    let named = match ty {
        Ty::Fn { ret, .. } => ret.as_ref(),
        other => other,
    };
    if let Ty::Named { name, .. } = named {
        return name.clone();
    }
    enums
        .get(enum_id.0)
        .map_or_else(|| "Enum".to_string(), |e| e.name.clone())
}

/// The nanoseconds in the unit of `time.sec`, `time.ms`, `time.us` or `time.ns`. The CFG holds
/// arithmetic instead of these calls, so no backend may import them as functions of a module.
pub fn duration_unit_nanos(module: &str, name: &str) -> Option<&'static str> {
    if module != "std.time" {
        return None;
    }
    Some(match name {
        "sec" => "1000000000",
        "ms" => "1000000",
        "us" => "1000",
        "ns" => "1",
        _ => return None,
    })
}
