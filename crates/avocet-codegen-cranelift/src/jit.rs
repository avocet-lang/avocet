use std::collections::{HashMap, HashSet};
use std::time::Instant;

use avocet_diag::{ByteSpan, SourceFile};
pub(crate) use avocet_hir::const_eval::{ConstVal, parse_int_literal};
use avocet_hir::const_eval::{eval_const_expr, parse_float_literal};
use avocet_hir::{
    EnumId, FloatUnaryOp, HirEnum, HirEnumVariantKind, HirExpr, HirExprKind, HirStruct, LocalId, Ty,
};
use avocet_mir::{
    MirBlock, MirCfgBody, MirExpr, MirExprKind, MirFn, MirInst, MirOperand, MirPlace, MirProgram,
    MirRvalue, MirStmt, MirTerminator, MirTest, clamp_bounds_are_proven_valid,
};
use avocet_parser::{AssignOp, BinaryOp, UnaryOp};
use avocet_rt::{
    avocet_alloc, avocet_alloc_at, avocet_drop, avocet_dup, avocet_list_get, avocet_list_get_bytes,
    avocet_list_insert_bytes, avocet_list_len, avocet_list_new, avocet_list_new_layout,
    avocet_list_push, avocet_list_push_bytes, avocet_list_remove_bytes, avocet_list_set,
    avocet_list_set_bytes, avocet_par_alloc_list, avocet_par_alloc_list_layout, avocet_par_dot_f64,
    avocet_par_map_affine_f64, avocet_par_reduce_sum_f32, avocet_par_reduce_sum_f64,
    avocet_par_reduce_sum_i64, avocet_par_scale_add_f32, avocet_par_scale_add_f64,
    avocet_par_zip_binop_f64, avocet_promote_atomic, avocet_str_append_owned, avocet_str_concat,
    avocet_str_contains, avocet_str_eq, avocet_str_from_bool, avocet_str_from_f64,
    avocet_str_from_i64, avocet_str_len, avocet_str_new, avocet_str_starts_with,
    avocet_tagged_alloc, avocet_tagged_field, avocet_tagged_new1, avocet_tagged_tag,
};
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    AbiParam, Block, FuncRef, GlobalValue, InstBuilder, MemFlags, StackSlot, StackSlotData,
    StackSlotKind, Type, Value, types,
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{DataId, FuncId, Linkage, Module};

#[path = "jit_c_abi.rs"]
mod jit_c_abi;
#[path = "jit_contracts.rs"]
pub(crate) mod jit_contracts;
#[path = "jit_core.rs"]
mod jit_core;
#[path = "jit_cow.rs"]
mod jit_cow;
#[path = "jit_ffi.rs"]
pub mod jit_ffi;
#[path = "jit_ownership.rs"]
mod jit_ownership;
#[path = "jit_par.rs"]
mod jit_par;
#[path = "jit_project.rs"]
pub(crate) mod jit_project;
#[path = "jit_task.rs"]
mod jit_task;
#[path = "jit_unused_loads.rs"]
mod jit_unused_loads;
#[path = "jit_values.rs"]
mod jit_values;

/// Detects imports lowered directly by Cranelift instead of linked to a project module.
pub(crate) fn is_native_builtin_import(module: &str, name: &str) -> bool {
    let callee = format!("{module}.{name}");
    jit_ownership::native_sys_call(&callee).is_some()
        || jit_ownership::pool_ctor(&callee).is_some()
        || jit_task::closure_call(&callee).is_some()
        || matches!(
            callee.as_str(),
            "task.__await" | "task.__cancel" | "task.is_cancelled" | "task.sleep_ms"
        )
}

/// The constants of `mir` that can be inlined into the CFG as literals.
fn const_val_to_operand(val: &ConstVal, ty: &Ty) -> Option<avocet_mir::MirOperand> {
    match (val, ty) {
        (ConstVal::Int(n), Ty::Bool) => Some(avocet_mir::MirOperand::ConstBool(*n != 0)),
        (ConstVal::Int(n), Ty::U64) => {
            Some(avocet_mir::MirOperand::ConstU64((*n as u64).to_string()))
        }
        (ConstVal::Int(n), ty) if ty.is_int() => {
            Some(avocet_mir::MirOperand::ConstInt(n.to_string()))
        }
        (ConstVal::F64(f), Ty::F64) => Some(avocet_mir::MirOperand::ConstFloat(format!("{f:?}"))),
        (ConstVal::F32(f), Ty::F32) => Some(avocet_mir::MirOperand::ConstFloat32(format!("{f:?}"))),
        (ConstVal::Str(s), Ty::Str) => Some(avocet_mir::MirOperand::ConstStr(s.clone())),
        _ => None,
    }
}

fn collect_local_consts(
    block: &MirBlock,
    outer_env: &HashMap<String, ConstVal>,
    out: &mut Vec<(String, avocet_diag::ByteSpan, avocet_mir::MirOperand)>,
) {
    let mut env = outer_env.clone();
    for stmt in &block.stmts {
        match stmt {
            MirStmt::Const(c) => {
                if let Ok(val) = eval_const_expr(&c.value, &|name, _| env.get(name).cloned()) {
                    if let Some(op) = const_val_to_operand(&val, &c.ty) {
                        out.push((c.name.clone(), c.span, op));
                    }
                    env.insert(c.name.clone(), val);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                collect_local_consts_expr(condition, &env, out);
                collect_local_consts(body, &env, out);
            }
            MirStmt::For { plan, body, .. } => {
                match &plan.source {
                    avocet_mir::MirIterationSource::Expression(expr) => {
                        collect_local_consts_expr(expr, &env, out);
                    }
                    avocet_mir::MirIterationSource::Range(range) => {
                        collect_local_consts_expr(&range.start, &env, out);
                        collect_local_consts_expr(&range.end, &env, out);
                        if let Some(step) = &range.step {
                            collect_local_consts_expr(step, &env, out);
                        }
                    }
                }
                collect_local_consts(body, &env, out);
            }
            MirStmt::Defer { body, .. } => collect_local_consts_expr(body, &env, out),
            MirStmt::Assert {
                condition, message, ..
            } => {
                collect_local_consts_expr(condition, &env, out);
                if let Some(msg) = message {
                    collect_local_consts_expr(msg, &env, out);
                }
            }
            MirStmt::Expr(e) | MirStmt::Let { value: e, .. } => {
                collect_local_consts_expr(e, &env, out);
            }
            MirStmt::Assign { target, value, .. } => {
                collect_local_consts_expr(target, &env, out);
                collect_local_consts_expr(value, &env, out);
            }
            MirStmt::Return {
                value: Some(value), ..
            } => collect_local_consts_expr(value, &env, out),
            MirStmt::Return { value: None, .. } => {}
        }
    }
    if let Some(tail) = &block.tail_expr {
        collect_local_consts_expr(tail, &env, out);
    }
}

fn collect_local_consts_expr(
    expr: &MirExpr,
    env: &HashMap<String, ConstVal>,
    out: &mut Vec<(String, avocet_diag::ByteSpan, avocet_mir::MirOperand)>,
) {
    match &expr.kind {
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => collect_local_consts(b, env, out),
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_local_consts_expr(condition, env, out);
            collect_local_consts(then_branch, env, out);
            if let Some(eb) = else_branch {
                collect_local_consts_expr(eb, env, out);
            }
        }
        MirExprKind::Match { scrutinee, arms } => {
            collect_local_consts_expr(scrutinee, env, out);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_local_consts_expr(guard, env, out);
                }
                collect_local_consts_expr(&arm.body, env, out);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for part in parts {
                if let avocet_mir::MirStringPart::Expr { expr, .. } = part {
                    collect_local_consts_expr(expr, env, out);
                }
            }
        }
        MirExprKind::ListLit(items) | MirExprKind::TupleLit(items) => {
            for item in items {
                collect_local_consts_expr(item, env, out);
            }
        }
        MirExprKind::MapLit(entries) => {
            for entry in entries {
                collect_local_consts_expr(&entry.key, env, out);
                collect_local_consts_expr(&entry.value, env, out);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            for field in fields {
                collect_local_consts_expr(&field.value, env, out);
            }
        }
        MirExprKind::Lambda { body, .. }
        | MirExprKind::Unary { operand: body, .. }
        | MirExprKind::Field { base: body, .. }
        | MirExprKind::Try(body)
        | MirExprKind::Old { inner: body, .. } => {
            collect_local_consts_expr(body, env, out);
        }
        MirExprKind::Binary { left, right, .. }
        | MirExprKind::Index {
            base: left,
            index: right,
        } => {
            collect_local_consts_expr(left, env, out);
            collect_local_consts_expr(right, env, out);
        }
        MirExprKind::Call { callee, args } => {
            match callee {
                avocet_mir::MirCallee::Method { receiver, .. }
                | avocet_mir::MirCallee::BuiltinFloatUnary(_, receiver)
                | avocet_mir::MirCallee::BuiltinFloatMinMax { receiver, .. }
                | avocet_mir::MirCallee::Dynamic(receiver) => {
                    collect_local_consts_expr(receiver, env, out);
                }
                _ => {}
            }
            for arg in args {
                collect_local_consts_expr(&arg.expr, env, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn const_literals(mir: &MirProgram) -> HashMap<String, avocet_mir::MirOperand> {
    eval_consts(mir)
        .map(|values| {
            mir.consts
                .iter()
                .filter_map(|c| {
                    let literal = const_val_to_operand(values.get(&c.name)?, &c.ty)?;
                    Some((c.name.clone(), literal))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Replaces each reference in `mir` to a literal constant of another module of `project`
/// (`module.NAME`) with the literal, as `prepare_program` does for the module's own.
pub(crate) fn inline_imported_consts(
    mir: &mut MirProgram,
    own: &str,
    project: &[(&str, &MirProgram)],
) {
    let literals: HashMap<String, avocet_mir::MirOperand> = project
        .iter()
        .filter(|(module, _)| *module != own)
        .flat_map(|(module, other)| {
            const_literals(other)
                .into_iter()
                .map(move |(name, literal)| (format!("{module}.{name}"), literal))
        })
        .collect();
    if literals.is_empty() {
        return;
    }
    let bodies = mir
        .functions
        .iter_mut()
        .chain(mir.impls.iter_mut().flat_map(|i| i.methods.iter_mut()))
        .map(|f| &mut f.cfg)
        .chain(mir.tests.iter_mut().map(|t| &mut t.cfg));
    for cfg in bodies {
        jit_ownership::for_each_operand_mut(cfg, &mut |op| {
            if let avocet_mir::MirOperand::ConstRef { name, .. } = op
                && let Some(literal) = literals.get(name.as_str())
            {
                *op = literal.clone();
            }
        });
    }
}

/// Monomorphizes generic instances and normalizes CFG integer bindings to 64-bit words.
pub(crate) fn prepare_program(raw: &MirProgram) -> MirProgram {
    let mut mir = monomorphize_program(raw);
    jit_ownership::specialize_cfg_records(&mut mir);
    mir.structs.extend(
        mir.imported_structs
            .iter()
            .filter(|def| jit_project::is_runtime_record(&def.name))
            .map(jit_project::native_runtime_record),
    );
    // The records of C structs passed by value (FFI-6) are laid out like this module's own.
    mir.structs.extend(
        mir.imported_structs
            .iter()
            .filter(|def| def.name.starts_with(avocet_ffi::C_MODULE_PREFIX))
            .cloned(),
    );
    let base_env = eval_consts(&mir).unwrap_or_default();
    let literals = const_literals(&mir);
    let structs = mir.structs.clone();
    let bodies = mir
        .functions
        .iter_mut()
        .chain(mir.impls.iter_mut().flat_map(|i| i.methods.iter_mut()))
        .map(|f| (&f.body, &mut f.cfg))
        .chain(mir.tests.iter_mut().map(|t| (&t.body, &mut t.cfg)));
    for (source_body, cfg) in bodies {
        let mut local_literals = Vec::new();
        collect_local_consts(source_body, &base_env, &mut local_literals);
        jit_py::preserve_buffer_element_kinds(cfg, &structs, &mir.imported_structs);
        jit_ownership::widen_int_types(cfg);
        jit_ownership::for_each_operand_mut(cfg, &mut |op| {
            if let avocet_mir::MirOperand::ConstRef { name, decl_span } = op
                && let Some(literal) = local_literals
                    .iter()
                    .rev()
                    .find(|(n, span, _)| {
                        n == name && span.start <= decl_span.start && decl_span.end <= span.end
                    })
                    .map(|(_, _, literal)| literal)
                    .or_else(|| literals.get(name.as_str()))
            {
                *op = literal.clone();
            }
        });
    }
    mir
}
use jit_ownership::stack_object;
#[path = "jit_json.rs"]
pub(crate) mod jit_json;
#[path = "jit_py.rs"]
mod jit_py;
#[path = "jit_sys.rs"]
mod jit_sys;
pub(crate) use jit_ffi::{
    FfiLinkOptions, ForeignFnTable, declare_foreign_fns, load_foreign_symbols,
};

use crate::TestOutcome;
use crate::TestRunReport;
use crate::runtime::{
    TrapTable, avocet_rt_has_trap, avocet_rt_set_call_site, avocet_rt_trap, clear_trap_state,
    take_trap,
};
use avocet_mir::monomorphize_program;

pub(crate) struct RtFuncs {
    set_call_site: FuncId,
    trap: FuncId,
    has_trap: FuncId,
    record_shift_context: FuncId,
    record_clamp_context: FuncId,
    record_pool_exhaustion_context: FuncId,
    print_str: Option<FuncId>,
    print_i64: Option<FuncId>,
    print_f64: Option<FuncId>,
    print_bool: Option<FuncId>,
    alloc: FuncId,
    dup: FuncId,
    drop: FuncId,
    str_drop: FuncId,
    list_drop: FuncId,
    list_drop_str: FuncId,
    list_drop_lists: FuncId,
    list_drop_boxed: FuncId,
    list_dup_elems: FuncId,
    list_replace: FuncId,
    drop_deferred: FuncId,
    #[allow(dead_code)]
    enqueue_deferred_child: FuncId,
    drop_reuse: FuncId,
    alloc_at: FuncId,
    promote_atomic: FuncId,
    str_new: FuncId,
    str_len: FuncId,
    map_len: FuncId,
    str_eq: FuncId,
    str_concat: FuncId,
    str_append_owned: FuncId,
    str_from_i64: FuncId,
    str_from_f64: FuncId,
    str_from_bool: FuncId,
    str_contains: FuncId,
    str_starts_with: FuncId,
    list_new: FuncId,
    list_new_layout: FuncId,
    list_push: FuncId,
    list_push_bytes: FuncId,
    list_bounds: FuncId,
    list_len: FuncId,
    list_get: FuncId,
    list_get_bytes: FuncId,
    list_set: FuncId,
    list_set_bytes: FuncId,
    tagged_alloc: FuncId,
    tagged_new1: FuncId,
    tagged_tag: FuncId,
    tagged_field: FuncId,
    par_alloc_list: FuncId,
    par_alloc_list_layout: FuncId,
    gpu_dispatch: Option<FuncId>,
    gpu_scale_add_f64: Option<FuncId>,
    gpu_scale_add_f32: Option<FuncId>,
    gpu_map_affine_f64: Option<FuncId>,
    par_scale_add_f64: FuncId,
    par_scale_add_f32: FuncId,
    par_map_affine_f64: FuncId,
    par_zip_binop_f64: FuncId,
    par_reduce_sum_f64: FuncId,
    par_reduce_sum_f32: FuncId,
    par_dot_f64: FuncId,
    // RFC-0004 C FFI runtime (Week 42)
    str_from_c: FuncId,
    c_strlen: FuncId,
    // RFC-0004 짠3 Python FFI (Week 43).
    py_arg: FuncId,
    py_call: FuncId,
    py_getattr: FuncId,
    py_convert: FuncId,
    py_len: FuncId,
    py_as_buffer: FuncId,
    py_as_writable_buffer: FuncId,
    py_to_dlpack: FuncId,
    py_from_dlpack: FuncId,
    py_dlpack_to_list: FuncId,
    py_available: FuncId,
    py_free_threaded: FuncId,
    py_version: FuncId,
    py_err_message: FuncId,
    py_err_type: FuncId,
    pin_enter: FuncId,
    pin_exit: FuncId,
    /// `std.core` / `std.collections` entry points, indexed like `avocet_rt::CORE_FNS`.
    core: Vec<FuncId>,
}

#[derive(Copy, Clone)]
#[allow(dead_code)]
struct LocalRtRefs {
    riscv64: bool,
    set_cs: FuncRef,
    trap: FuncRef,
    has_trap: FuncRef,
    record_shift_context: FuncRef,
    record_clamp_context: FuncRef,
    record_pool_exhaustion_context: FuncRef,
    print_str: Option<FuncRef>,
    print_i64: Option<FuncRef>,
    print_f64: Option<FuncRef>,
    print_bool: Option<FuncRef>,
    alloc: FuncRef,
    dup: FuncRef,
    drop: FuncRef,
    str_drop: FuncRef,
    list_drop: FuncRef,
    list_drop_str: FuncRef,
    list_drop_lists: FuncRef,
    list_drop_boxed: FuncRef,
    list_dup_elems: FuncRef,
    list_replace: FuncRef,
    drop_deferred: FuncRef,
    drop_reuse: FuncRef,
    alloc_at: FuncRef,
    promote_atomic: FuncRef,
    str_new: FuncRef,
    str_len: FuncRef,
    map_len: FuncRef,
    str_eq: FuncRef,
    str_concat: FuncRef,
    str_append_owned: FuncRef,
    str_from_i64: FuncRef,
    str_from_f64: FuncRef,
    str_from_bool: FuncRef,
    str_contains: FuncRef,
    str_starts_with: FuncRef,
    list_new: FuncRef,
    list_new_layout: FuncRef,
    list_push: FuncRef,
    list_push_bytes: FuncRef,
    list_bounds: FuncRef,
    list_len: FuncRef,
    list_get: FuncRef,
    list_get_bytes: FuncRef,
    list_set: FuncRef,
    list_set_bytes: FuncRef,
    tagged_alloc: FuncRef,
    tagged_new1: FuncRef,
    tagged_tag: FuncRef,
    tagged_field: FuncRef,
    par_alloc_list: FuncRef,
    par_alloc_list_layout: FuncRef,
    gpu_dispatch: Option<FuncRef>,
    gpu_scale_add_f64: Option<FuncRef>,
    gpu_scale_add_f32: Option<FuncRef>,
    gpu_map_affine_f64: Option<FuncRef>,
    par_scale_add_f64: FuncRef,
    par_scale_add_f32: FuncRef,
    par_map_affine_f64: FuncRef,
    par_zip_binop_f64: FuncRef,
    par_reduce_sum_f64: FuncRef,
    par_reduce_sum_f32: FuncRef,
    par_dot_f64: FuncRef,
    str_from_c: FuncRef,
    c_strlen: FuncRef,
    py_arg: FuncRef,
    py_call: FuncRef,
    py_getattr: FuncRef,
    py_convert: FuncRef,
    py_len: FuncRef,
    py_as_buffer: FuncRef,
    py_as_writable_buffer: FuncRef,
    py_to_dlpack: FuncRef,
    py_from_dlpack: FuncRef,
    py_dlpack_to_list: FuncRef,
    py_available: FuncRef,
    py_free_threaded: FuncRef,
    py_version: FuncRef,
    py_err_message: FuncRef,
    py_err_type: FuncRef,
    pin_enter: FuncRef,
    pin_exit: FuncRef,
}

impl RtFuncs {
    fn import_into<M: Module>(
        &self,
        module: &mut M,
        func: &mut cranelift_codegen::ir::Function,
    ) -> LocalRtRefs {
        LocalRtRefs {
            riscv64: module.isa().name() == "riscv64",
            set_cs: module.declare_func_in_func(self.set_call_site, func),
            trap: module.declare_func_in_func(self.trap, func),
            has_trap: module.declare_func_in_func(self.has_trap, func),
            record_shift_context: module.declare_func_in_func(self.record_shift_context, func),
            record_clamp_context: module.declare_func_in_func(self.record_clamp_context, func),
            record_pool_exhaustion_context: module
                .declare_func_in_func(self.record_pool_exhaustion_context, func),
            print_str: self
                .print_str
                .map(|id| module.declare_func_in_func(id, func)),
            print_i64: self
                .print_i64
                .map(|id| module.declare_func_in_func(id, func)),
            print_f64: self
                .print_f64
                .map(|id| module.declare_func_in_func(id, func)),
            print_bool: self
                .print_bool
                .map(|id| module.declare_func_in_func(id, func)),
            alloc: module.declare_func_in_func(self.alloc, func),
            dup: module.declare_func_in_func(self.dup, func),
            drop: module.declare_func_in_func(self.drop, func),
            str_drop: module.declare_func_in_func(self.str_drop, func),
            list_drop: module.declare_func_in_func(self.list_drop, func),
            list_drop_str: module.declare_func_in_func(self.list_drop_str, func),
            list_drop_lists: module.declare_func_in_func(self.list_drop_lists, func),
            list_drop_boxed: module.declare_func_in_func(self.list_drop_boxed, func),
            list_dup_elems: module.declare_func_in_func(self.list_dup_elems, func),
            list_replace: module.declare_func_in_func(self.list_replace, func),
            drop_deferred: module.declare_func_in_func(self.drop_deferred, func),
            drop_reuse: module.declare_func_in_func(self.drop_reuse, func),
            alloc_at: module.declare_func_in_func(self.alloc_at, func),
            promote_atomic: module.declare_func_in_func(self.promote_atomic, func),
            str_new: module.declare_func_in_func(self.str_new, func),
            str_len: module.declare_func_in_func(self.str_len, func),
            map_len: module.declare_func_in_func(self.map_len, func),
            str_eq: module.declare_func_in_func(self.str_eq, func),
            str_concat: module.declare_func_in_func(self.str_concat, func),
            str_append_owned: module.declare_func_in_func(self.str_append_owned, func),
            str_from_i64: module.declare_func_in_func(self.str_from_i64, func),
            str_from_f64: module.declare_func_in_func(self.str_from_f64, func),
            str_from_bool: module.declare_func_in_func(self.str_from_bool, func),
            str_contains: module.declare_func_in_func(self.str_contains, func),
            str_starts_with: module.declare_func_in_func(self.str_starts_with, func),
            list_new: module.declare_func_in_func(self.list_new, func),
            list_new_layout: module.declare_func_in_func(self.list_new_layout, func),
            list_push: module.declare_func_in_func(self.list_push, func),
            list_push_bytes: module.declare_func_in_func(self.list_push_bytes, func),
            list_bounds: module.declare_func_in_func(self.list_bounds, func),
            list_len: module.declare_func_in_func(self.list_len, func),
            list_get: module.declare_func_in_func(self.list_get, func),
            list_get_bytes: module.declare_func_in_func(self.list_get_bytes, func),
            list_set: module.declare_func_in_func(self.list_set, func),
            list_set_bytes: module.declare_func_in_func(self.list_set_bytes, func),
            tagged_alloc: module.declare_func_in_func(self.tagged_alloc, func),
            tagged_new1: module.declare_func_in_func(self.tagged_new1, func),
            tagged_tag: module.declare_func_in_func(self.tagged_tag, func),
            tagged_field: module.declare_func_in_func(self.tagged_field, func),
            par_alloc_list: module.declare_func_in_func(self.par_alloc_list, func),
            par_alloc_list_layout: module.declare_func_in_func(self.par_alloc_list_layout, func),
            gpu_dispatch: self
                .gpu_dispatch
                .map(|id| module.declare_func_in_func(id, func)),
            gpu_scale_add_f64: self
                .gpu_scale_add_f64
                .map(|id| module.declare_func_in_func(id, func)),
            gpu_scale_add_f32: self
                .gpu_scale_add_f32
                .map(|id| module.declare_func_in_func(id, func)),
            gpu_map_affine_f64: self
                .gpu_map_affine_f64
                .map(|id| module.declare_func_in_func(id, func)),
            par_scale_add_f64: module.declare_func_in_func(self.par_scale_add_f64, func),
            par_scale_add_f32: module.declare_func_in_func(self.par_scale_add_f32, func),
            par_map_affine_f64: module.declare_func_in_func(self.par_map_affine_f64, func),
            par_zip_binop_f64: module.declare_func_in_func(self.par_zip_binop_f64, func),
            par_reduce_sum_f64: module.declare_func_in_func(self.par_reduce_sum_f64, func),
            par_reduce_sum_f32: module.declare_func_in_func(self.par_reduce_sum_f32, func),
            par_dot_f64: module.declare_func_in_func(self.par_dot_f64, func),
            str_from_c: module.declare_func_in_func(self.str_from_c, func),
            c_strlen: module.declare_func_in_func(self.c_strlen, func),
            py_arg: module.declare_func_in_func(self.py_arg, func),
            py_call: module.declare_func_in_func(self.py_call, func),
            py_getattr: module.declare_func_in_func(self.py_getattr, func),
            py_convert: module.declare_func_in_func(self.py_convert, func),
            py_len: module.declare_func_in_func(self.py_len, func),
            py_as_buffer: module.declare_func_in_func(self.py_as_buffer, func),
            py_as_writable_buffer: module.declare_func_in_func(self.py_as_writable_buffer, func),
            py_to_dlpack: module.declare_func_in_func(self.py_to_dlpack, func),
            py_from_dlpack: module.declare_func_in_func(self.py_from_dlpack, func),
            py_dlpack_to_list: module.declare_func_in_func(self.py_dlpack_to_list, func),
            py_available: module.declare_func_in_func(self.py_available, func),
            py_free_threaded: module.declare_func_in_func(self.py_free_threaded, func),
            py_version: module.declare_func_in_func(self.py_version, func),
            py_err_message: module.declare_func_in_func(self.py_err_message, func),
            py_err_type: module.declare_func_in_func(self.py_err_type, func),
            pin_enter: module.declare_func_in_func(self.pin_enter, func),
            pin_exit: module.declare_func_in_func(self.pin_exit, func),
        }
    }
}

/// Stable backing buffer for UTF-8 string literals embedded in JIT-compiled code.
#[derive(Default)]
pub(crate) struct StringPool {
    buffers: Vec<Box<[u64]>>,
}

impl StringPool {
    fn intern(&mut self, s: &str) -> *const u64 {
        let boxed: Box<[u64]> = static_string_data(s)
            .chunks_exact(8)
            .map(|word| u64::from_le_bytes(word.try_into().unwrap()))
            .collect();
        let ptr = boxed.as_ptr();
        self.buffers.push(boxed);
        ptr
    }
}

/// String literal storage shared by JIT and AOT: static header, byte length, and UTF-8 with a NUL.
pub(crate) fn static_string_data(s: &str) -> Box<[u8]> {
    let header = avocet_rt::ObjHeader::new_static_const().load_raw();
    let mut bytes = Vec::with_capacity((17 + s.len()).next_multiple_of(8));
    bytes.extend_from_slice(&header.to_le_bytes());
    bytes.extend_from_slice(&(s.len() as u64).to_le_bytes());
    bytes.extend_from_slice(s.as_bytes());
    bytes.resize((bytes.len() + 1).next_multiple_of(8), 0);
    bytes.into_boxed_slice()
}

/// Strategy for emitting UTF-8 string literal pointers in JIT (host heap pool) vs AOT (`.rodata` `DataId`).
pub(crate) enum StringSource<'b> {
    Jit(&'b mut StringPool),
    Aot(&'b HashMap<String, DataId>),
}

enum LocalStringSource<'b> {
    Jit(&'b mut StringPool),
    Aot(AotStrings),
}

/// The `.rodata` strings an AOT function may use. Each one becomes a global value of the
/// function at its first use, so the function's CLIF depends only on the strings it uses, in the
/// order it uses them: deterministic, and unchanged when another function's strings change,
/// which the persistent function cache relies on (DESIGN-CG-007).
struct AotStrings {
    /// Each string's data object, whether the linker resolves it in this object, and TLS.
    symbols: HashMap<String, (DataId, bool, bool)>,
    declared: HashMap<String, GlobalValue>,
}

impl<'b> StringSource<'b> {
    fn reborrow(&mut self) -> StringSource<'_> {
        match self {
            StringSource::Jit(pool) => StringSource::Jit(pool),
            StringSource::Aot(ids) => StringSource::Aot(ids),
        }
    }

    fn bind_in_func<M: Module>(
        self,
        module: &mut M,
        func: &mut cranelift_codegen::ir::Function,
    ) -> LocalStringSource<'b> {
        match self {
            StringSource::Jit(pool) => LocalStringSource::Jit(pool),
            StringSource::Aot(ids) => {
                let _ = func;
                let symbols = ids
                    .iter()
                    .map(|(s, &data_id)| {
                        let decl = module.declarations().get_data_decl(data_id);
                        (s.clone(), (data_id, decl.linkage.is_final(), decl.tls))
                    })
                    .collect();
                LocalStringSource::Aot(AotStrings {
                    symbols,
                    declared: HashMap::new(),
                })
            }
        }
    }
}

impl LocalStringSource<'_> {
    fn emit_static_string(
        &mut self,
        builder: &mut FunctionBuilder<'_>,
        ptr_ty: Type,
        s: &str,
    ) -> Result<Value, String> {
        let base = match self {
            LocalStringSource::Jit(pool) => {
                let ptr = pool.intern(s);
                builder.ins().iconst(ptr_ty, ptr as i64)
            }
            LocalStringSource::Aot(strings) => {
                let gv = match strings.declared.get(s) {
                    Some(&gv) => gv,
                    None => {
                        let &(data_id, colocated, tls) =
                            strings.symbols.get(s).ok_or_else(|| {
                                format!("missing AOT .rodata entry for string literal {s:?}")
                            })?;
                        // As `Module::declare_data_in_func`.
                        let name = builder.func.declare_imported_user_function(
                            cranelift_codegen::ir::UserExternalName {
                                namespace: 1,
                                index: data_id.as_u32(),
                            },
                        );
                        let gv = builder.func.create_global_value(
                            cranelift_codegen::ir::GlobalValueData::Symbol {
                                name: cranelift_codegen::ir::ExternalName::user(name),
                                offset: cranelift_codegen::ir::immediates::Imm64::new(0),
                                colocated,
                                tls,
                            },
                        );
                        strings.declared.insert(s.to_string(), gv);
                        gv
                    }
                };
                builder.ins().symbol_value(ptr_ty, gv)
            }
        };
        Ok(builder.ins().iadd_imm(base, 8))
    }
}

pub(crate) use jit_ownership::MapDescriptorCache;
pub use jit_ownership::{MapDescriptorSummary, map_descriptor_summary};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeExport {
    pub return_type: Ty,
    pub owned_params: Vec<bool>,
}

/// Metadata table for struct/enum layouts and compiled impl methods shared across the module.
pub(crate) struct ProgramMeta<'a> {
    pub(crate) gpu_sites: HashMap<ByteSpan, (usize, &'a [usize])>,
    pub(crate) structs: &'a [HirStruct],
    pub(crate) struct_by_name: HashMap<String, usize>,
    pub(crate) enums: &'a [HirEnum],
    pub(crate) enum_by_name: HashMap<String, usize>,
    /// `(type_name, method_name) -> (FuncId, return_ty, is_mut_self)`
    pub(crate) methods: HashMap<(String, String), (FuncId, Ty, bool)>,
    /// Cross-module imported functions: `(module_name, fn_name) -> FuncId`
    pub(crate) imported_fns: HashMap<(String, String), FuncId>,
    pub(crate) fn_ids: Vec<Option<FuncId>>,
    /// C functions imported through `use c` (Week 42).
    pub(crate) foreign_fns: ForeignFnTable,
    /// Functions emitted from ownership-annotated CFG MIR (filled by [`Self::select_owned_cfg`]).
    pub(crate) owned_cfg_fns: HashSet<FuncId>,
    /// Functions a native CFG body may call: `name -> (FuncId, return type)`.
    pub(crate) cfg_callees: HashMap<String, (FuncId, Ty)>,
    /// Per function index: which parameters Perceus made `owned` heap parameters. The callee
    /// consumes such an argument, so a tree-MIR caller passes it a reference of its own.
    pub(crate) owned_params: Vec<Vec<bool>>,
    /// The same for impl methods, by `(type name, method name)`; the receiver comes first.
    pub(crate) owned_method_params: HashMap<(String, String), Vec<bool>>,
    /// Functions of modules compiled earlier that follow the native calling convention (see
    /// [`ProgramMeta::native_exports`]), by their call spelling `module.fn`, with their return
    /// types. Native bodies of this module may call them.
    pub(crate) imported_native: HashMap<String, NativeExport>,
    pub(crate) owned_imports: &'a std::collections::BTreeSet<String>,
    pub(crate) release_planner: avocet_mir::ReleasePlanner<'a>,
}

impl<'a> ProgramMeta<'a> {
    pub(crate) fn plan_release(
        &self,
        ty: &Ty,
    ) -> Result<avocet_mir::ReleasePlan, avocet_mir::UnsupportedRelease> {
        self.release_planner.plan(ty)
    }

    pub(crate) fn layouts(&self) -> &avocet_hir::ValueLayouts<'a> {
        self.release_planner.layouts()
    }

    pub(crate) fn can_call_native_import(&self, name: &str) -> bool {
        self.imported_native.get(name).is_some_and(|export| {
            !export.owned_params.contains(&true) || self.owned_imports.contains(name)
        })
    }

    /// Chooses which concrete functions and impl methods take the native ownership-lowering
    /// CFG path. Generic templates keep CFGs typed by their parameters; `lower_and_check`
    /// rebuilt each specialization's CFG with concrete types before Perceus, so instances are
    /// candidates. Overloaded names are left out because a callee name must pick one body.
    pub(crate) fn select_owned_cfg(&mut self, functions: &[MirFn], impls: &[avocet_mir::MirImpl]) {
        let owned_flags = |f: &MirFn| -> Vec<bool> {
            f.cfg
                .params
                .iter()
                .map(|p| {
                    p.ownership == avocet_mir::ParamOwnership::Owned && avocet_mir::needs_rc(&p.ty)
                })
                .collect()
        };
        let own_method_params: Vec<_> = impls
            .iter()
            .filter(|imp| imp.generic_params.is_empty())
            .flat_map(|imp| {
                let tname = target_type_name(&imp.target_type);
                imp.methods
                    .iter()
                    .map(move |m| ((tname.clone(), m.sig.name.clone()), owned_flags(m)))
            })
            .collect();
        // Methods of other modules' types (`jit_project::add_foreign_methods`) keep theirs.
        self.owned_method_params.extend(own_method_params);
        self.owned_params = functions.iter().map(owned_flags).collect();
        let mut candidates: Vec<(String, FuncId, &MirFn)> = Vec::new();
        for (idx, f) in functions.iter().enumerate() {
            if let Some(id) = self.fn_ids.get(idx).copied().flatten()
                && f.sig.generic_params.is_empty()
            {
                candidates.push((f.sig.name.clone(), id, f));
            }
        }
        // Perceus gives every `.m(...)` call site the parameter modes of the first method
        // named `m`; a method whose own modes differ would be called with the wrong protocol.
        let mut call_modes: HashMap<&str, Vec<avocet_mir::ParamOwnership>> = HashMap::new();
        for m in impls
            .iter()
            .filter(|imp| imp.generic_params.is_empty())
            .flat_map(|imp| &imp.methods)
        {
            call_modes
                .entry(m.sig.name.as_str())
                .or_insert_with(|| m.cfg.params.iter().map(|p| p.ownership).collect());
        }
        for imp in impls.iter().filter(|imp| imp.generic_params.is_empty()) {
            let tname = target_type_name(&imp.target_type);
            // A specialized impl of a generic type (`Holder<i64>`) is called on receivers that
            // `specialize_cfg_records` typed by the instance name.
            let key_type = match &imp.target_type {
                Ty::Named { args, .. } if !args.is_empty() => imp.target_type.to_string(),
                _ => tname.clone(),
            };
            for m in imp
                .methods
                .iter()
                .filter(|m| m.sig.generic_params.is_empty())
            {
                let modes: Vec<_> = m.cfg.params.iter().map(|p| p.ownership).collect();
                if call_modes.get(m.sig.name.as_str()) != Some(&modes) {
                    continue;
                }
                if let Some(&(id, ..)) = self.methods.get(&(tname.clone(), m.sig.name.clone())) {
                    candidates.push((jit_ownership::method_key(&key_type, &m.sig.name), id, m));
                }
            }
        }
        let mut seen = HashMap::new();
        for (name, ..) in &candidates {
            *seen.entry(name.clone()).or_insert(0) += 1;
        }
        // Two trait impls on one type share a `methods` entry; skip such names too.
        let mut ids = HashMap::new();
        for (_, id, _) in &candidates {
            *ids.entry(*id).or_insert(0) += 1;
        }
        candidates.retain(|(name, id, _)| seen[name] == 1 && ids[id] == 1);
        let (selected, callees) = jit_ownership::owned_cfg_functions(&candidates, self);
        self.owned_cfg_fns = selected;
        self.cfg_callees = callees;
    }

    /// The functions of `module_name` that a native body in another module may call, by their
    /// call spelling `module.fn`. They return a value the caller owns, and an FBIP body can
    /// consume an argument when the caller transfers its reference.
    pub(crate) fn native_exports(
        &self,
        module_name: &str,
        mir: &MirProgram,
    ) -> HashMap<String, NativeExport> {
        let local_types = jit_project::local_types(mir);
        let qualify = |ty| jit_project::qualify_ty(ty, module_name, &local_types);
        mir.functions
            .iter()
            .zip(&self.fn_ids)
            .zip(&self.owned_params)
            .filter_map(|((f, id), owned)| {
                let id = (*id)?;
                let callable = self
                    .cfg_callees
                    .get(&f.sig.name)
                    .is_some_and(|(callee, _)| *callee == id);
                (callable && (f.sig.is_pub || f.sig.is_default_thunk())).then(|| {
                    (
                        format!("{module_name}.{}", f.sig.name),
                        NativeExport {
                            return_type: qualify(&f.sig.return_type),
                            owned_params: owned.clone(),
                        },
                    )
                })
            })
            .chain(
                mir.impls
                    .iter()
                    .filter(|imp| imp.generic_params.is_empty())
                    .flat_map(|imp| imp.methods.iter().map(move |m| (imp, m)))
                    .filter_map(|(imp, m)| {
                        let tname = target_type_name(&imp.target_type);
                        let method = &m.sig.name;
                        let &(id, ref ret, _) =
                            self.methods.get(&(tname.clone(), method.clone()))?;
                        // A method of a type of this module, by the key an importer calls it with.
                        let local = !tname.contains('.')
                            && (self.struct_by_name.contains_key(&tname)
                                || self.enum_by_name.contains_key(&tname));
                        // A specialized impl (`Holder<i64>`) is selected by its instance name;
                        // importers call it as `m.Holder::get$i64`, whose suffix names the instance.
                        let key_type = match &imp.target_type {
                            Ty::Named { args, .. } if !args.is_empty() => {
                                imp.target_type.to_string()
                            }
                            _ => tname.clone(),
                        };
                        let callable = self
                            .cfg_callees
                            .get(&jit_ownership::method_key(&key_type, method))
                            .is_some_and(|(callee, _)| *callee == id);
                        let owned = self
                            .owned_method_params
                            .get(&(tname.clone(), method.clone()))
                            .cloned()
                            .unwrap_or_default();
                        (local && callable).then(|| {
                            (
                                jit_ownership::method_key(
                                    &format!("{module_name}.{tname}"),
                                    method,
                                ),
                                NativeExport {
                                    return_type: qualify(ret),
                                    owned_params: owned,
                                },
                            )
                        })
                    }),
            )
            .collect()
    }

    fn struct_def(&self, ty: &Ty) -> Option<&'a HirStruct> {
        if let Ty::Named { name, .. } = ty {
            self.struct_by_name
                .get(name)
                .and_then(|&idx| self.structs.get(idx))
        } else {
            None
        }
    }

    /// The body size of the record or tuple type `record`.
    fn record_size(&self, record: &Ty) -> Result<usize, String> {
        avocet_hir::ValueLayouts::new(self.structs)
            .record_layout(record)
            .map(|layout| layout.size)
            .map_err(|e| format!("no layout for '{record}': {e}"))
    }

    /// The byte offset of field `index` in the body of the record or tuple type `record`.
    fn record_offset(&self, record: &Ty, index: usize) -> Result<i32, String> {
        avocet_hir::ValueLayouts::new(self.structs)
            .field_offset(record, index)
            .map(|offset| offset as i32)
            .map_err(|e| format!("no layout for field {index} of '{record}': {e}"))
    }

    fn struct_field_index(&self, name: &str, field: &str) -> Option<(usize, &'a Ty)> {
        let idx = *self.struct_by_name.get(name)?;
        let s = self.structs.get(idx)?;
        s.fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == field)
            .map(|(i, f)| (i, &f.ty))
    }

    /// Byte offset and type of `field` in a value of type `record`.
    fn record_slot(&self, record: &Ty, field: &str) -> Option<(usize, Ty)> {
        match record {
            Ty::Tuple(elems) => {
                let idx = field.parse::<usize>().ok()?;
                let offset = avocet_hir::ValueLayouts::new(self.structs)
                    .field_offset(record, idx)
                    .ok()?;
                elems.get(idx).map(|ty| (offset, ty.clone()))
            }
            ty => {
                let (idx, _) = self.struct_field_index(&target_type_name(ty), field)?;
                let layouts = avocet_hir::ValueLayouts::new(self.structs);
                let offset = layouts.field_offset(ty, idx).ok()?;
                let field_ty = layouts.record_field_types(ty).ok()?.get(idx)?.clone();
                Some((offset, field_ty))
            }
        }
    }

    /// The heap box variant `tag` of the enum, `Optional` or `Result` type `ty` allocates.
    fn variant_box(&self, ty: &Ty, tag: usize) -> Option<avocet_mir::VariantBox> {
        match self.plan_release(ty).ok()?.root().release.clone() {
            avocet_mir::ReleaseClass::Variant { mut variants } if tag < variants.len() => {
                Some(variants.swap_remove(tag))
            }
            _ => None,
        }
    }

    fn enum_variant_tag(
        &self,
        enum_id: Option<EnumId>,
        enum_name: &str,
        variant: &str,
    ) -> Option<(i64, usize)> {
        // By name first: an enum of another module carries that module's id.
        let e = self
            .enum_by_name
            .get(enum_name)
            .and_then(|&idx| self.enums.get(idx))
            .or_else(|| enum_id.and_then(|eid| self.enums.get(eid.0)))?;
        e.variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.name == variant)
            .map(|(i, v)| {
                let arity = match &v.kind {
                    HirEnumVariantKind::Unit => 0,
                    HirEnumVariantKind::Tuple(tys) => tys.len(),
                    HirEnumVariantKind::Struct(fields) => fields.len(),
                };
                (i as i64, arity)
            })
    }
}

/// Computes Granlund?밠ontgomery `(magic, shift, add_lhs)` for exact signed 64-bit
/// division by any positive constant `d >= 2` (Hacker's Delight 짠10-3).
#[cfg(test)]
pub(crate) fn signed_magic_i64(d: i64) -> (i64, u32, bool) {
    debug_assert!(d >= 2);
    let ad = d as u128;
    let two63: u128 = 1u128 << 63;
    let anc = two63 - 1 - (two63 % ad);
    let mut p: u32 = 63;
    let mut q1 = two63 / anc;
    let mut r1 = two63 % anc;
    let mut q2 = two63 / ad;
    let mut r2 = two63 % ad;
    loop {
        p += 1;
        q1 <<= 1;
        r1 <<= 1;
        if r1 >= anc {
            q1 += 1;
            r1 -= anc;
        }
        q2 <<= 1;
        r2 <<= 1;
        if r2 >= ad {
            q2 += 1;
            r2 -= ad;
        }
        let delta = ad - r2;
        if !(q1 < delta || (q1 == delta && r1 == 0)) {
            break;
        }
    }
    let m = q2 + 1;
    let shift = p - 64;
    let add_lhs = m >= two63;
    (m as i64, shift, add_lhs)
}

/// `v` as the 64-bit word lists, tagged boxes and runtime helpers store: an `f64` as its bit
/// pattern and an `f32` as its zero-extended bit pattern, as in the tree translator.
pub(crate) fn float_to_word(builder: &mut FunctionBuilder<'_>, v: Value) -> Value {
    match builder.func.dfg.value_type(v) {
        types::F64 => builder.ins().bitcast(types::I64, MemFlags::new(), v),
        types::F32 => {
            let bits = builder.ins().bitcast(types::I32, MemFlags::new(), v);
            builder.ins().uextend(types::I64, bits)
        }
        _ => v,
    }
}

/// The value of type `ty` stored in the 64-bit word `bits` (see [`float_to_word`]).
pub(crate) fn word_to_value(builder: &mut FunctionBuilder<'_>, bits: Value, ty: &Ty) -> Value {
    match ty {
        Ty::F64 => builder.ins().bitcast(types::F64, MemFlags::new(), bits),
        Ty::F32 => {
            let low = builder.ins().ireduce(types::I32, bits);
            builder.ins().bitcast(types::F32, MemFlags::new(), low)
        }
        _ => sign_extend_narrow(builder, bits, ty),
    }
}

pub(crate) fn clif_val_ty(ty: &Ty) -> Type {
    match ty {
        Ty::F32 => types::F32,
        Ty::F64 => types::F64,
        Ty::Named { name, .. } if name == "std.arena.Id" => types::I128,
        Ty::Optional(inner) if matches!(inner.as_ref(), Ty::Named { name, .. } if name == "std.arena.Id") => {
            types::I128
        }
        _ => types::I64,
    }
}

fn clif_mem_ty(ty: &Ty) -> Type {
    match ty {
        Ty::Bool | Ty::I8 | Ty::U8 => types::I8,
        Ty::I16 | Ty::U16 => types::I16,
        Ty::I32 | Ty::U32 => types::I32,
        _ => clif_val_ty(ty),
    }
}

fn load_layout_value(builder: &mut FunctionBuilder<'_>, ptr: Value, offset: i32, ty: &Ty) -> Value {
    if *ty == Ty::Unit {
        return zero_value(builder, clif_val_ty(ty));
    }
    let mem_ty = clif_mem_ty(ty);
    let value = builder.ins().load(mem_ty, MemFlags::new(), ptr, offset);
    if mem_ty == clif_val_ty(ty) {
        value
    } else if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32) {
        builder.ins().sextend(clif_val_ty(ty), value)
    } else {
        builder.ins().uextend(clif_val_ty(ty), value)
    }
}

fn store_layout_value(
    builder: &mut FunctionBuilder<'_>,
    value: Value,
    ptr: Value,
    offset: i32,
    ty: &Ty,
) {
    if *ty == Ty::Unit {
        return;
    }
    let mem_ty = clif_mem_ty(ty);
    // A float literal is an `f64`; an `f32` field holds it rounded, as `f32(...)` would.
    let value = match (builder.func.dfg.value_type(value), mem_ty) {
        (types::F64, types::F32) => builder.ins().fdemote(types::F32, value),
        (types::F32, types::F64) => builder.ins().fpromote(types::F64, value),
        (from, to) if from.is_int() && to.is_int() && from.bits() > to.bits() => {
            builder.ins().ireduce(to, value)
        }
        // A literal `none` is one zero word; an `Id<T>?` slot holds two.
        (types::I64, types::I128) => builder.ins().uextend(types::I128, value),
        _ => value,
    };
    builder.ins().store(MemFlags::new(), value, ptr, offset);
}

/// Bytes per element of a `[ty]` list buffer. Scalars narrower than a word are packed at their
/// C size (`[u8]` 1, `[i32]`/`[f32]` 4), so a list can be handed to C without copying (Week 91).
pub(crate) fn list_element_stride(ty: &Ty, structs: &[HirStruct]) -> usize {
    avocet_hir::ValueLayouts::new(structs)
        .element_stride(ty)
        .unwrap_or(8)
        .max(1)
}

/// The sign-extended value of a narrow signed integer whose low bits `bits` holds; other
/// types are returned unchanged. Packed list elements are read zero-extended.
pub(crate) fn sign_extend_narrow(builder: &mut FunctionBuilder<'_>, bits: Value, ty: &Ty) -> Value {
    let narrow = match ty {
        Ty::I8 => types::I8,
        Ty::I16 => types::I16,
        Ty::I32 => types::I32,
        _ => return bits,
    };
    if builder.func.dfg.value_type(bits) != types::I64 {
        return bits;
    }
    let low = builder.ins().ireduce(narrow, bits);
    builder.ins().sextend(types::I64, low)
}

/// `data + idx * stride` for a power-of-two element stride.
fn list_elem_addr(
    builder: &mut FunctionBuilder<'_>,
    data: Value,
    idx: Value,
    stride: usize,
) -> Value {
    let offset = if stride.is_power_of_two() {
        builder
            .ins()
            .ishl_imm(idx, i64::from(stride.trailing_zeros()))
    } else {
        builder.ins().imul_imm(idx, stride as i64)
    };
    builder.ins().iadd(data, offset)
}

/// Loads a list element word of `stride` bytes, zero-extended to 64 bits.
fn load_elem_word(builder: &mut FunctionBuilder<'_>, addr: Value, stride: usize) -> Value {
    let flags = MemFlags::new();
    match stride {
        1 => builder.ins().uload8(types::I64, flags, addr, 0),
        2 => builder.ins().uload16(types::I64, flags, addr, 0),
        4 => builder.ins().uload32(flags, addr, 0),
        _ => builder.ins().load(types::I64, flags, addr, 0),
    }
}

/// Stores the low `stride` bytes of a list element word.
fn store_elem_word(builder: &mut FunctionBuilder<'_>, word: Value, addr: Value, stride: usize) {
    let flags = MemFlags::new();
    match stride {
        1 => builder.ins().istore8(flags, word, addr, 0),
        2 => builder.ins().istore16(flags, word, addr, 0),
        4 => builder.ins().istore32(flags, word, addr, 0),
        _ => builder.ins().store(flags, word, addr, 0),
    };
}

/// `1` when two values of a type with primitive equality (`avocet_hir::has_primitive_equality`)
/// are equal: strings by content, floats numerically, `Unit` always, and integers, `bool`,
/// `std.arena.Id`, `Duration`, `Instant` and `ffi.Ptr` by their native value.
pub(crate) fn emit_primitive_eq(
    builder: &mut FunctionBuilder<'_>,
    str_eq: FuncRef,
    lhs: Value,
    rhs: Value,
    ty: &Ty,
) -> Value {
    match ty {
        Ty::Unit => builder.ins().iconst(types::I64, 1),
        Ty::Str => {
            let call = builder.ins().call(str_eq, &[lhs, rhs]);
            builder.inst_results(call)[0]
        }
        t if t.is_float() => {
            let equal = builder.ins().fcmp(FloatCC::Equal, lhs, rhs);
            builder.ins().uextend(types::I64, equal)
        }
        _ => {
            let equal = builder.ins().icmp(IntCC::Equal, lhs, rhs);
            builder.ins().uextend(types::I64, equal)
        }
    }
}

/// Runtime handles for borrowed Map iteration and lookup (RFC-0019 Map equality).
#[derive(Clone, Copy)]
pub(crate) struct MapEqRefs {
    pub map_len: FuncRef,
    pub iter_begin: FuncRef,
    pub iter_next: FuncRef,
    pub iter_end: FuncRef,
    pub lookup: FuncRef,
}

/// Map equality (DESIGN-FE-003): equal lengths, then every left entry's key is looked up in
/// the right Map without cloning and the two borrowed values are compared by `value_eq`,
/// which receives the loaded values and returns `1` when they are equal. Value comparison is
/// the generated MIR equality function or a primitive comparison; only iteration and lookup
/// are Map-specific.
pub(crate) fn emit_map_eq(
    builder: &mut FunctionBuilder<'_>,
    refs: MapEqRefs,
    lhs: Value,
    rhs: Value,
    value_ty: &Ty,
    value_eq: &mut dyn FnMut(&mut FunctionBuilder<'_>, Value, Value) -> Result<Value, String>,
) -> Result<Value, String> {
    let MapEqRefs {
        map_len,
        iter_begin,
        iter_next,
        iter_end,
        lookup,
    } = refs;
    let left_len_call = builder.ins().call(map_len, &[lhs]);
    let right_len_call = builder.ins().call(map_len, &[rhs]);
    let left_len = builder.inst_results(left_len_call)[0];
    let right_len = builder.inst_results(right_len_call)[0];
    let same_len = builder.ins().icmp(IntCC::Equal, left_len, right_len);
    let zero = builder.ins().iconst(types::I64, 0);
    let begin = builder.create_block();
    let len_mismatch = builder.create_block();
    let head = builder.create_block();
    let body = builder.create_block();
    let done = builder.create_block();
    let value_mismatch = builder.create_block();
    let lookup_mismatch = builder.create_block();
    let merge = builder.create_block();
    builder.append_block_param(merge, types::I64);
    builder.ins().brif(same_len, begin, &[], len_mismatch, &[]);

    builder.switch_to_block(begin);
    let iter_slot = builder.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        avocet_rt::AVOCET_MAP_ITER_STATE_BYTES as u32,
        3,
    ));
    let key_word_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let key_bytes_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let key_len_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let left_value_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let right_value_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
    let found_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 1, 0));
    let ptr_ty = builder.func.dfg.value_type(lhs);
    let iter_ptr = builder.ins().stack_addr(ptr_ty, iter_slot, 0);
    let key_word_ptr = builder.ins().stack_addr(ptr_ty, key_word_slot, 0);
    let key_bytes_ptr = builder.ins().stack_addr(ptr_ty, key_bytes_slot, 0);
    let key_len_ptr = builder.ins().stack_addr(ptr_ty, key_len_slot, 0);
    let left_value_ptr = builder.ins().stack_addr(ptr_ty, left_value_slot, 0);
    let right_value_ptr = builder.ins().stack_addr(ptr_ty, right_value_slot, 0);
    let found_ptr = builder.ins().stack_addr(ptr_ty, found_slot, 0);
    let _ = builder.ins().call(iter_begin, &[lhs, iter_ptr]);
    builder.ins().jump(head, &[]);

    builder.switch_to_block(head);
    let zero_word = builder.ins().iconst(types::I64, 0);
    let zero_byte = builder.ins().iconst(types::I8, 0);
    builder
        .ins()
        .store(MemFlags::new(), zero_word, key_word_ptr, 0);
    builder
        .ins()
        .store(MemFlags::new(), zero_word, key_bytes_ptr, 0);
    builder
        .ins()
        .store(MemFlags::new(), zero_word, key_len_ptr, 0);
    builder
        .ins()
        .store(MemFlags::new(), zero_word, left_value_ptr, 0);
    builder
        .ins()
        .store(MemFlags::new(), zero_byte, found_ptr, 0);
    let next_status = builder.ins().call(
        iter_next,
        &[
            iter_ptr,
            key_word_ptr,
            key_bytes_ptr,
            key_len_ptr,
            left_value_ptr,
            found_ptr,
        ],
    );
    let _ = builder.inst_results(next_status)[0];
    let found = builder.ins().load(types::I8, MemFlags::new(), found_ptr, 0);
    let has_entry = builder.ins().icmp_imm(IntCC::NotEqual, found, 0);
    builder.ins().brif(has_entry, body, &[], done, &[]);

    builder.switch_to_block(body);
    let key_word = builder
        .ins()
        .load(types::I64, MemFlags::new(), key_word_ptr, 0);
    let key_bytes = builder
        .ins()
        .load(types::I64, MemFlags::new(), key_bytes_ptr, 0);
    let key_len = builder
        .ins()
        .load(types::I64, MemFlags::new(), key_len_ptr, 0);
    let lookup_status = builder.ins().call(
        lookup,
        &[
            rhs,
            key_word,
            key_bytes,
            key_len,
            right_value_ptr,
            found_ptr,
        ],
    );
    let _ = builder.inst_results(lookup_status)[0];
    let found = builder.ins().load(types::I8, MemFlags::new(), found_ptr, 0);
    let found_key = builder.ins().icmp_imm(IntCC::NotEqual, found, 0);
    let compare = builder.create_block();
    builder
        .ins()
        .brif(found_key, compare, &[], lookup_mismatch, &[]);

    builder.switch_to_block(compare);
    let left_value = builder
        .ins()
        .load(ptr_ty, MemFlags::new(), left_value_ptr, 0);
    let right_value = builder
        .ins()
        .load(ptr_ty, MemFlags::new(), right_value_ptr, 0);
    let left = load_layout_value(builder, left_value, 0, value_ty);
    let right = load_layout_value(builder, right_value, 0, value_ty);
    let equal = value_eq(builder, left, right)?;
    let equal = builder.ins().icmp_imm(IntCC::NotEqual, equal, 0);
    builder.ins().brif(equal, head, &[], value_mismatch, &[]);

    builder.switch_to_block(done);
    let _ = builder.ins().call(iter_end, &[iter_ptr]);
    let one = builder.ins().iconst(types::I64, 1);
    builder.ins().jump(merge, &[one]);

    builder.switch_to_block(value_mismatch);
    let _ = builder.ins().call(iter_end, &[iter_ptr]);
    builder.ins().jump(merge, &[zero]);

    builder.switch_to_block(lookup_mismatch);
    let _ = builder.ins().call(iter_end, &[iter_ptr]);
    builder.ins().jump(merge, &[zero]);

    builder.switch_to_block(len_mismatch);
    builder.ins().jump(merge, &[zero]);

    for block in [
        begin,
        head,
        body,
        compare,
        done,
        value_mismatch,
        lookup_mismatch,
        len_mismatch,
    ] {
        builder.seal_block(block);
    }
    builder.switch_to_block(merge);
    builder.seal_block(merge);
    Ok(builder.block_params(merge)[0])
}

/// `avocet_drop_reuse_sized(old)` for a record of type `old_ty`, allocated as
/// `(record_size, 8)` like `alloc_at`: the reuse token, or null. A pinned record the caller
/// owns alone yields a fresh token holding its fields, and the original stays for foreign code
/// (RFC-0004 rule 2).
fn emit_drop_reuse(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    meta: &ProgramMeta<'_>,
    old_ptr: Value,
    old_ty: &Ty,
) -> Result<Value, String> {
    let size = builder
        .ins()
        .iconst(types::I64, meta.record_size(old_ty)? as i64);
    let align = builder.ins().iconst(types::I64, 8);
    let call = builder.ins().call(rt.drop_reuse, &[old_ptr, size, align]);
    Ok(builder.inst_results(call)[0])
}

/// The heap fields `(index, type)` a record reused through the token `tok` releases: those
/// no `alloc_at` on the token keeps in place.
fn reuse_released_fields(
    cfg: &MirCfgBody,
    meta: &ProgramMeta<'_>,
    tok: &MirPlace,
    type_name: &str,
) -> Vec<(usize, Ty)> {
    let preserved: HashSet<&str> = cfg
        .blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .filter_map(|inst| match inst {
            MirInst::Assign {
                rvalue:
                    MirRvalue::AllocAt {
                        token: Some(MirOperand::Place(t)),
                        preserved_fields,
                        ..
                    },
                ..
            } if t == tok => Some(preserved_fields),
            _ => None,
        })
        .flatten()
        .map(String::as_str)
        .collect();
    meta.struct_by_name
        .get(type_name)
        .map(|&id| {
            meta.structs[id]
                .fields
                .iter()
                .enumerate()
                .filter(|(_, f)| {
                    avocet_mir::needs_rc(&f.ty) && !preserved.contains(f.name.as_str())
                })
                .map(|(i, f)| (i, f.ty.clone()))
                .collect()
        })
        .unwrap_or_default()
}

/// Positions of `names`, by name.
pub(crate) fn index_by_name<'n>(names: impl Iterator<Item = &'n str>) -> HashMap<String, usize> {
    names.enumerate().map(|(i, n)| (n.to_string(), i)).collect()
}

pub(crate) fn target_type_name(ty: &Ty) -> String {
    match ty {
        Ty::Named { name, .. } => name.clone(),
        other => other.to_string(),
    }
}

// JIT allocations are not guaranteed to be within the range of a 32-bit relative reference.
// Mark function and data references as non-colocated so Cranelift emits address-sized ones.
struct FarJitModule(JITModule);

/// Whether an allocation far from the code can overflow one of these relocations. That depends
/// on the allocator, so debug builds check the kinds instead of waiting for a distant address.
fn has_near_relocs(relocs: &[cranelift_codegen::FinalizedMachReloc]) -> bool {
    use cranelift_codegen::binemit::Reloc;
    relocs.iter().any(|reloc| {
        matches!(
            reloc.kind,
            Reloc::X86PCRel4 | Reloc::X86CallPCRel4 | Reloc::Arm64Call
        )
    })
}

impl std::ops::Deref for FarJitModule {
    type Target = JITModule;
    fn deref(&self) -> &JITModule {
        &self.0
    }
}

impl std::ops::DerefMut for FarJitModule {
    fn deref_mut(&mut self) -> &mut JITModule {
        &mut self.0
    }
}

impl Module for FarJitModule {
    fn isa(&self) -> &dyn cranelift_codegen::isa::TargetIsa {
        self.0.isa()
    }
    fn declarations(&self) -> &cranelift_module::ModuleDeclarations {
        self.0.declarations()
    }
    fn declare_function(
        &mut self,
        name: &str,
        linkage: Linkage,
        signature: &cranelift_codegen::ir::Signature,
    ) -> cranelift_module::ModuleResult<FuncId> {
        self.0.declare_function(name, linkage, signature)
    }
    fn declare_anonymous_function(
        &mut self,
        signature: &cranelift_codegen::ir::Signature,
    ) -> cranelift_module::ModuleResult<FuncId> {
        self.0.declare_anonymous_function(signature)
    }
    fn declare_data(
        &mut self,
        name: &str,
        linkage: Linkage,
        writable: bool,
        tls: bool,
    ) -> cranelift_module::ModuleResult<cranelift_module::DataId> {
        self.0.declare_data(name, linkage, writable, tls)
    }
    fn declare_anonymous_data(
        &mut self,
        writable: bool,
        tls: bool,
    ) -> cranelift_module::ModuleResult<cranelift_module::DataId> {
        self.0.declare_anonymous_data(writable, tls)
    }
    fn declare_func_in_func(
        &mut self,
        id: FuncId,
        func: &mut cranelift_codegen::ir::Function,
    ) -> cranelift_codegen::ir::FuncRef {
        let reference = self.0.declare_func_in_func(id, func);
        func.dfg.ext_funcs[reference].colocated = false;
        reference
    }
    fn declare_data_in_func(
        &self,
        data: cranelift_module::DataId,
        func: &mut cranelift_codegen::ir::Function,
    ) -> cranelift_codegen::ir::GlobalValue {
        let reference = self.0.declare_data_in_func(data, func);
        if let cranelift_codegen::ir::GlobalValueData::Symbol { colocated, .. } =
            &mut func.global_values[reference]
        {
            *colocated = false;
        }
        reference
    }
    fn define_function_with_control_plane(
        &mut self,
        id: FuncId,
        ctx: &mut cranelift_codegen::Context,
        control: &mut cranelift_codegen::control::ControlPlane,
    ) -> cranelift_module::ModuleResult<()> {
        self.0
            .define_function_with_control_plane(id, ctx, control)?;
        debug_assert!(
            !ctx.compiled_code()
                .is_some_and(|code| has_near_relocs(code.buffer.relocs())),
            "JIT function {id} refers to a symbol by a 32-bit distance"
        );
        Ok(())
    }
    fn define_function_bytes(
        &mut self,
        id: FuncId,
        func: &cranelift_codegen::ir::Function,
        alignment: u64,
        bytes: &[u8],
        relocs: &[cranelift_codegen::FinalizedMachReloc],
    ) -> cranelift_module::ModuleResult<()> {
        self.0
            .define_function_bytes(id, func, alignment, bytes, relocs)
    }
    fn define_data(
        &mut self,
        id: cranelift_module::DataId,
        data: &cranelift_module::DataDescription,
    ) -> cranelift_module::ModuleResult<()> {
        self.0.define_data(id, data)
    }
}

pub(crate) fn compile_and_run_tests(
    source: &SourceFile,
    raw_mir: &MirProgram,
    filter: Option<&str>,
    ffi: &FfiLinkOptions,
    show_stdout: bool,
) -> Result<TestRunReport, String> {
    let total_start = Instant::now();

    // Week 21: Monomorphize all generic function instantiations before Cranelift codegen.
    let mir = prepare_program(raw_mir);

    let mut flag_builder = settings::builder();
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("is_pic", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("opt_level", "speed")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("enable_llvm_abi_extensions", "true")
        .map_err(|e| format!("cranelift flag error: {e}"))?;

    let isa_builder =
        cranelift_native::builder().map_err(|e| format!("host ISA unavailable: {e}"))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| format!("failed to build host ISA: {e}"))?;

    let mut jit_builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    register_runtime_symbols(&mut jit_builder);
    // Kept alive until the tests below have run: JIT code calls into these libraries.
    let _ffi_libs = load_foreign_symbols(&mut jit_builder, &mir, ffi)?;

    let mut module = FarJitModule(JITModule::new(jit_builder));
    let ptr_ty = module.target_config().pointer_type();
    let rt_funcs = declare_runtime_funcs(&mut module, false, false, show_stdout)?;
    let foreign_fns = declare_foreign_fns(&mut module, &mir, ptr_ty)?;

    // Evaluate top-level compile-time constants
    let const_values = eval_consts(&mir)?;

    // Build struct & enum lookup tables
    let mut struct_by_name = HashMap::new();
    for (i, s) in mir.structs.iter().enumerate() {
        struct_by_name.insert(s.name.clone(), i);
    }
    let mut enum_by_name = HashMap::new();
    for (i, e) in mir.enums.iter().enumerate() {
        enum_by_name.insert(e.name.clone(), i);
    }

    // Declare all concrete (non-generic) user functions
    let mut fn_ids: Vec<Option<FuncId>> = Vec::with_capacity(mir.functions.len());
    for f in &mir.functions {
        if !f.sig.generic_params.is_empty() {
            fn_ids.push(None);
            continue;
        }
        let mut sig = module.make_signature();
        for p in &f.sig.params {
            let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
            sig.params.push(AbiParam::new(param_ty));
        }
        sig.returns
            .push(AbiParam::new(clif_val_ty(&f.sig.return_type)));
        let symbol = format!("avocet_fn_{}_{}", f.sig.id.0, f.sig.name);
        let id = module
            .declare_function(&symbol, Linkage::Local, &sig)
            .map_err(|e| format!("failed to declare function '{}': {e}", f.sig.name))?;
        fn_ids.push(Some(id));
    }

    // Declare all concrete impl methods
    let mut methods: HashMap<(String, String), (FuncId, Ty, bool)> = HashMap::new();
    let mut method_entries: Vec<(FuncId, &MirFn)> = Vec::new();
    for (imp_idx, imp) in mir.impls.iter().enumerate() {
        if !imp.generic_params.is_empty() {
            continue;
        }
        let tname = target_type_name(&imp.target_type);
        for (m_idx, m) in imp.methods.iter().enumerate() {
            if !m.sig.generic_params.is_empty() {
                continue;
            }
            let mut sig = module.make_signature();
            for p in &m.sig.params {
                let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
                sig.params.push(AbiParam::new(param_ty));
            }
            sig.returns
                .push(AbiParam::new(clif_val_ty(&m.sig.return_type)));
            let symbol = format!(
                "avocet_impl_{imp_idx}_{m_idx}_{}_{}",
                tname.replace('.', "_"),
                m.sig.name
            );
            let id = module
                .declare_function(&symbol, Linkage::Local, &sig)
                .map_err(|e| format!("failed to declare method '{tname}.{}': {e}", m.sig.name))?;
            let is_mut_self = m.sig.params.first().is_some_and(|p| p.is_self && p.is_mut);
            methods.insert(
                (tname.clone(), m.sig.name.clone()),
                (id, m.sig.return_type.clone(), is_mut_self),
            );
            method_entries.push((id, m));
        }
    }

    let mut meta = ProgramMeta {
        gpu_sites: HashMap::new(),
        structs: &mir.structs,
        struct_by_name,
        enums: &mir.enums,
        enum_by_name,
        methods,
        imported_fns: HashMap::new(),
        fn_ids,
        foreign_fns,
        owned_cfg_fns: HashSet::new(),
        cfg_callees: HashMap::new(),
        owned_params: Vec::new(),
        owned_method_params: HashMap::new(),
        imported_native: HashMap::new(),
        owned_imports: &mir.owned_imports,
        release_planner: avocet_mir::ReleasePlanner::from_defs(&mir.structs, &mir.enums),
    };
    meta.select_owned_cfg(&mir.functions, &mir.impls);

    // Select matching tests
    let selected_tests: Vec<(usize, &MirTest)> = mir
        .tests
        .iter()
        .enumerate()
        .filter(|(_, t)| filter.is_none_or(|f| t.name.contains(f)))
        .collect();

    let mut test_func_ids: Vec<(String, FuncId)> = Vec::with_capacity(selected_tests.len());
    for (idx, test) in &selected_tests {
        let mut sig = module.make_signature();
        sig.returns.push(AbiParam::new(types::I64));
        let symbol = format!("avocet_test_{idx}");
        let id = module
            .declare_function(&symbol, Linkage::Local, &sig)
            .map_err(|e| format!("failed to declare test '{}': {e}", test.name))?;
        test_func_ids.push((test.name.clone(), id));
    }

    let mut traps = TrapTable::default();
    let mut string_pool = StringPool::default();
    let mut map_descriptors = MapDescriptorCache::default();
    let mut builder_ctx = FunctionBuilderContext::new();
    let mut ctx = module.make_context();

    // Compile all concrete user functions (using native FBIP CFG codegen when reuse_sites > 0!)
    for (idx, f) in mir.functions.iter().enumerate() {
        let Some(func_id) = meta.fn_ids[idx] else {
            continue;
        };
        if use_fbip_cfg_path(f) {
            compile_native_cfg_fn(
                &mut module,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                f,
                &meta,
                &rt_funcs,
                &mut traps,
                StringSource::Jit(&mut string_pool),
                &mut map_descriptors,
                ptr_ty,
            )?;
        } else {
            compile_user_fn(
                &mut module,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                f,
                &meta,
                &rt_funcs,
                &const_values,
                &mut traps,
                StringSource::Jit(&mut string_pool),
                &mut map_descriptors,
                ptr_ty,
            )?;
        }
    }

    // Compile all impl methods
    for (func_id, m) in method_entries {
        compile_user_fn(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            func_id,
            m,
            &meta,
            &rt_funcs,
            &const_values,
            &mut traps,
            StringSource::Jit(&mut string_pool),
            &mut map_descriptors,
            ptr_ty,
        )?;
    }

    // Compile selected tests
    let mut native_tests = Vec::with_capacity(test_func_ids.len());
    for ((_, test), (_, func_id)) in selected_tests.iter().zip(test_func_ids.iter()) {
        let native = compile_test_fn(
            &mut module,
            &mut ctx,
            &mut builder_ctx,
            *func_id,
            test,
            &meta,
            &rt_funcs,
            &mut traps,
            &mut string_pool,
            &mut map_descriptors,
            ptr_ty,
        )
        .map_err(|err| {
            builder_ctx = FunctionBuilderContext::new();
            test_compile_failure(source, test, &err)
        });
        native_tests.push(native);
    }

    module
        .finalize_definitions()
        .map_err(|e| format!("failed to finalize JIT definitions: {e}"))?;

    let compile_ms = total_start.elapsed().as_secs_f64() * 1000.0;

    // Execute every selected test natively (keeping `string_pool` alive throughout execution!)
    let _args = ProgramArgs::set(source.name());
    let mut outcomes = Vec::with_capacity(test_func_ids.len());
    for ((name, func_id), native) in test_func_ids.into_iter().zip(native_tests) {
        // A test that did not compile fails alone; the others still run (LANG-10).
        let native = match native {
            Ok(native) => native,
            Err(diagnostic) => {
                outcomes.push(TestOutcome {
                    name,
                    passed: false,
                    duration_ms: 0.0,
                    diagnostic: Some(diagnostic),
                });
                continue;
            }
        };
        let code_ptr = module.get_finalized_function(func_id);
        #[allow(unsafe_code)]
        let test_fn: extern "C" fn() -> i64 = unsafe {
            // SAFETY: `func_id` was declared with signature `() -> I64` and finalized by `module`.
            std::mem::transmute(code_ptr)
        };

        clear_trap_state();
        avocet_rt::prepare_map_counters_for_jit_test();
        let jit_scope = avocet_rt::JitAllocScope::enter();
        let run_start = Instant::now();
        let _ = test_fn();
        let duration_ms = run_start.elapsed().as_secs_f64() * 1000.0;
        avocet_rt::dump_map_counters_if_requested(Some(&name));
        let audit = jit_scope.reclaim_and_finish();
        let trap = take_trap();
        check_jit_audit(&name, &audit, trap.is_some(), native)?;

        let diagnostic = trap.map(|(trap_id, cs)| traps.to_diagnostic(source, trap_id, cs));
        let passed = diagnostic.is_none();
        outcomes.push(TestOutcome {
            name,
            passed,
            duration_ms,
            diagnostic,
        });
    }

    // Keep string pool alive until all JIT test calls complete.
    drop(string_pool);
    // Every test has returned and its allocation scope reclaimed its objects, so no code
    // pointer from this module is used again.
    #[allow(unsafe_code)]
    unsafe {
        module.0.free_memory()
    };

    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    Ok(TestRunReport {
        outcomes,
        compile_ms,
        total_ms,
    })
}

/// The diagnostic of a test whose body code generation rejected: `E4017` at the test.
fn test_compile_failure(source: &SourceFile, test: &MirTest, err: &str) -> avocet_diag::Diagnostic {
    // A body the native ownership path rejected names what it rejected (FN-4).
    if jit_ownership::rejection(&test.cfg).is_some() {
        let mut diagnostic = jit_project::unsupported_body(source, &test.cfg, test.span);
        diagnostic.message = diagnostic.message.replace("in this body", "in this test");
        return diagnostic;
    }
    avocet_diag::Diagnostic::builder(
        avocet_diag::ErrorCode::E4017,
        format!("Native code generation does not support this test yet: {err}."),
    )
    .with_span(source.diagnostic_span(
        test.span,
        avocet_diag::SpanRole::Primary,
        Some("this test was not compiled; the other tests still run".to_string()),
        true,
    ))
    .build()
}

/// While alive, `std.env.args()` in JIT-run code reports `[program]`: a test sees its source
/// file as the program rather than the `avocet` command line that runs it.
struct ProgramArgs;

impl ProgramArgs {
    fn set(program: &str) -> Self {
        avocet_rt::sys::set_program_args(Some(vec![program.to_string()]));
        ProgramArgs
    }
}

impl Drop for ProgramArgs {
    fn drop(&mut self) {
        avocet_rt::sys::set_program_args(None);
    }
}

/// A test whose body is emitted natively releases every value it allocates: it calls only
/// native, FBIP, scalar-only and `std.par` kernel functions, none of which leaks. Any
/// allocation reclaimed at teardown is then a leak, so the strict gate is the default for it.
/// A tree-MIR test body counts no references by design and is checked only on request.
/// `AVOCET_STRICT_ALLOC_AUDIT=1` applies the gate to every test and `=0` to none.
///
/// A trapped test unwinds without running its remaining `drop`s, so the values it still held
/// are reclaimed at teardown by design; the strict gate only applies to tests that finished.
fn check_jit_audit(
    name: &str,
    audit: &avocet_rt::AuditReport,
    trapped: bool,
    native: bool,
) -> Result<(), String> {
    let requested = std::env::var_os("AVOCET_STRICT_ALLOC_AUDIT");
    let strict = strict_alloc_gate(
        requested.as_ref().and_then(|value| value.to_str()),
        trapped,
        native,
    );
    if audit.double_free_attempts > 0
        || audit.layout_mismatches > 0
        || (strict && audit.reclaimed_on_teardown > 0)
    {
        return Err(format!(
            "avocet-rt memory audit failed in test '{name}': double_free={}, layout_mismatch={}, reclaimed_on_teardown={}",
            audit.double_free_attempts, audit.layout_mismatches, audit.reclaimed_on_teardown,
        ));
    }
    Ok(())
}

/// Whether a finished test must reclaim nothing at teardown (see `check_jit_audit`).
fn strict_alloc_gate(requested: Option<&str>, trapped: bool, native: bool) -> bool {
    !trapped
        && match requested {
            Some("1") => true,
            Some("0") => false,
            _ => native,
        }
}

/// Compiles a multi-module/multi-package Avocet project in a single Cranelift `JITModule`
/// and runs all matching inline `test` blocks across all modules with cross-module calls resolved.
pub(crate) fn compile_and_run_project_tests(
    modules: &[(String, &SourceFile, &MirProgram)],
    filter: Option<&str>,
    ffi: &FfiLinkOptions,
    show_stdout: bool,
) -> Result<TestRunReport, String> {
    if modules.len() == 1 {
        let (_, src, mir) = &modules[0];
        return compile_and_run_tests(src, mir, filter, ffi, show_stdout);
    }

    let total_start = Instant::now();
    let mut mono_mirs: Vec<MirProgram> = modules
        .iter()
        .map(|(_, _, raw)| prepare_program(raw))
        .collect();
    {
        let raw: Vec<(&str, &MirProgram)> = modules
            .iter()
            .map(|(name, _, mir)| (name.as_str(), *mir))
            .collect();
        for ((name, _, _), mir) in modules.iter().zip(mono_mirs.iter_mut()) {
            inline_imported_consts(mir, name, &raw);
        }
    }

    let mut flag_builder = settings::builder();
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("is_pic", "false")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("opt_level", "speed")
        .map_err(|e| format!("cranelift flag error: {e}"))?;
    flag_builder
        .set("enable_llvm_abi_extensions", "true")
        .map_err(|e| format!("cranelift flag error: {e}"))?;

    let isa_builder =
        cranelift_native::builder().map_err(|e| format!("host ISA unavailable: {e}"))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| format!("failed to build host ISA: {e}"))?;

    let mut jit_builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    register_runtime_symbols(&mut jit_builder);
    let mut _ffi_libs = Vec::with_capacity(modules.len());
    for (_, _, m) in modules {
        _ffi_libs.push(load_foreign_symbols(&mut jit_builder, m, ffi)?);
    }

    let mut jit_mod = FarJitModule(JITModule::new(jit_builder));
    let ptr_ty = jit_mod.target_config().pointer_type();
    let rt_funcs = declare_runtime_funcs(&mut jit_mod, false, false, show_stdout)?;

    struct DeclaredModule<'a> {
        mod_name: &'a str,
        const_values: HashMap<String, ConstVal>,
        fn_ids: Vec<Option<FuncId>>,
        methods: HashMap<(String, String), (FuncId, Ty, bool)>,
        method_entries: Vec<(FuncId, &'a MirFn)>,
        selected_tests: Vec<(String, FuncId, &'a MirTest)>,
    }

    let mut all_exported_fns: HashMap<(String, String), FuncId> = HashMap::new();
    // Every concrete impl method by `(module, impl, method)` index, for importers.
    let mut all_method_ids: HashMap<(usize, usize, usize), FuncId> = HashMap::new();
    // Each module sees the records, constants and methods of the others under qualified names.
    let project: Vec<(&str, &MirProgram)> = modules
        .iter()
        .zip(mono_mirs.iter())
        .map(|((name, _, _), mir)| (name.as_str(), mir))
        .collect();
    let mut declared_modules: Vec<DeclaredModule<'_>> = Vec::with_capacity(modules.len());

    // Pass 1: Declare all functions, impl methods, and tests across every module.
    for (m_idx, ((mod_name, _, _), mir)) in modules.iter().zip(mono_mirs.iter()).enumerate() {
        let safe_mod = mod_name.replace(['.', '-'], "_");
        let const_values = jit_project::project_consts(m_idx, &project)?;

        let mut fn_ids: Vec<Option<FuncId>> = Vec::with_capacity(mir.functions.len());
        for f in &mir.functions {
            if !f.sig.generic_params.is_empty() {
                fn_ids.push(None);
                continue;
            }
            let mut sig = jit_mod.make_signature();
            for p in &f.sig.params {
                let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
                sig.params.push(AbiParam::new(param_ty));
            }
            sig.returns
                .push(AbiParam::new(clif_val_ty(&f.sig.return_type)));
            let symbol = format!("avocet_jit_m{m_idx}_{safe_mod}_fn_{}", f.sig.name);
            let id = jit_mod
                .declare_function(&symbol, Linkage::Local, &sig)
                .map_err(|e| {
                    format!(
                        "failed to declare project function '{mod_name}.{}': {e}",
                        f.sig.name
                    )
                })?;
            all_exported_fns.insert((mod_name.clone(), f.sig.name.clone()), id);
            fn_ids.push(Some(id));
        }

        let mut methods: HashMap<(String, String), (FuncId, Ty, bool)> = HashMap::new();
        let mut method_entries: Vec<(FuncId, &MirFn)> = Vec::new();
        for (imp_idx, imp) in mir.impls.iter().enumerate() {
            if !imp.generic_params.is_empty() {
                continue;
            }
            let tname = target_type_name(&imp.target_type);
            for (meth_idx, m) in imp.methods.iter().enumerate() {
                if !m.sig.generic_params.is_empty() {
                    continue;
                }
                let mut sig = jit_mod.make_signature();
                for p in &m.sig.params {
                    let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
                    sig.params.push(AbiParam::new(param_ty));
                }
                sig.returns
                    .push(AbiParam::new(clif_val_ty(&m.sig.return_type)));
                let symbol = format!(
                    "avocet_jit_m{m_idx}_{safe_mod}_impl_{imp_idx}_{meth_idx}_{}_{}",
                    tname.replace(['.', '-'], "_"),
                    m.sig.name
                );
                let id = jit_mod
                    .declare_function(&symbol, Linkage::Local, &sig)
                    .map_err(|e| {
                        format!(
                            "failed to declare project method '{mod_name}::{tname}.{}': {e}",
                            m.sig.name
                        )
                    })?;
                let is_mut_self = m.sig.params.first().is_some_and(|p| p.is_self && p.is_mut);
                methods.insert(
                    (tname.clone(), m.sig.name.clone()),
                    (id, m.sig.return_type.clone(), is_mut_self),
                );
                all_method_ids.insert((m_idx, imp_idx, meth_idx), id);
                method_entries.push((id, m));
            }
        }

        let mut selected_tests: Vec<(String, FuncId, &MirTest)> = Vec::new();
        for (t_idx, test) in mir.tests.iter().enumerate() {
            let display_name = format!("{mod_name}::{}", test.name);
            if filter.is_some_and(|f| !display_name.contains(f) && !test.name.contains(f)) {
                continue;
            }
            let mut sig = jit_mod.make_signature();
            sig.returns.push(AbiParam::new(types::I64));
            let symbol = format!("avocet_jit_m{m_idx}_test_{t_idx}");
            let id = jit_mod
                .declare_function(&symbol, Linkage::Local, &sig)
                .map_err(|e| format!("failed to declare test '{display_name}': {e}"))?;
            selected_tests.push((display_name, id, test));
        }

        declared_modules.push(DeclaredModule {
            mod_name: mod_name.as_str(),
            const_values,
            fn_ids,
            methods,
            method_entries,
            selected_tests,
        });
    }

    let mut traps =
        TrapTable::for_project(modules.iter().map(|(name, _, _)| name.clone()).collect());
    let mut string_pool = StringPool::default();
    let mut builder_ctx = FunctionBuilderContext::new();
    let mut ctx = jit_mod.make_context();
    let mut test_func_ids: Vec<(String, FuncId)> = Vec::new();
    let mut native_tests: Vec<Result<bool, avocet_diag::Diagnostic>> = Vec::new();
    let project_types: Vec<_> = (0..project.len())
        .map(|i| jit_project::project_types(i, &project))
        .collect();
    // Every module sees the native exports of every other one, also of modules compiled after
    // it: an instance a dependency compiles for its caller's type calls the caller's methods
    // back (`lib.first_name$app_2eUser` calls `app.User::name`). Selection only grows with
    // more native imports, so it is repeated until no module's exports change.
    let mut native_exports: HashMap<String, NativeExport> = HashMap::new();
    for _ in 0..=project.len() {
        let mut next = HashMap::new();
        for (m_idx, (decl, mir)) in declared_modules.iter().zip(mono_mirs.iter()).enumerate() {
            let (structs, enums) = &project_types[m_idx];
            let mut meta = ProgramMeta {
                gpu_sites: HashMap::new(),
                structs,
                struct_by_name: index_by_name(structs.iter().map(|s| s.name.as_str())),
                enums,
                enum_by_name: index_by_name(enums.iter().map(|e| e.name.as_str())),
                methods: decl.methods.clone(),
                imported_fns: all_exported_fns.clone(),
                fn_ids: decl.fn_ids.clone(),
                foreign_fns: declare_foreign_fns(&mut jit_mod, mir, ptr_ty)?,
                owned_cfg_fns: HashSet::new(),
                cfg_callees: HashMap::new(),
                owned_params: Vec::new(),
                owned_method_params: HashMap::new(),
                imported_native: native_exports.clone(),
                owned_imports: &mir.owned_imports,
                release_planner: avocet_mir::ReleasePlanner::from_defs(structs, enums),
            };
            jit_project::add_foreign_methods(
                &jit_project::foreign_methods(m_idx, &project),
                |f| {
                    all_method_ids
                        .get(&(f.module, f.imp_idx, f.meth_idx))
                        .copied()
                },
                &mut meta.methods,
                &mut meta.owned_method_params,
            );
            meta.select_owned_cfg(&mir.functions, &mir.impls);
            next.extend(meta.native_exports(decl.mod_name, mir));
        }
        let stable = next.len() == native_exports.len()
            && next.keys().all(|k| native_exports.contains_key(k));
        native_exports = next;
        if stable {
            break;
        }
    }

    // Pass 2: Compile every module's functions, impl methods, and selected tests.
    for (m_idx, (decl, mir)) in declared_modules
        .into_iter()
        .zip(mono_mirs.iter())
        .enumerate()
    {
        traps.set_current_module(m_idx);
        let (structs, enums) = &project_types[m_idx];
        let mut meta = ProgramMeta {
            gpu_sites: HashMap::new(),
            structs,
            struct_by_name: index_by_name(structs.iter().map(|s| s.name.as_str())),
            enums,
            enum_by_name: index_by_name(enums.iter().map(|e| e.name.as_str())),
            methods: decl.methods,
            imported_fns: all_exported_fns.clone(),
            fn_ids: decl.fn_ids,
            foreign_fns: declare_foreign_fns(&mut jit_mod, mir, ptr_ty)?,
            owned_cfg_fns: HashSet::new(),
            cfg_callees: HashMap::new(),
            owned_params: Vec::new(),
            owned_method_params: HashMap::new(),
            imported_native: native_exports.clone(),
            owned_imports: &mir.owned_imports,
            release_planner: avocet_mir::ReleasePlanner::from_defs(structs, enums),
        };
        jit_project::add_foreign_methods(
            &jit_project::foreign_methods(m_idx, &project),
            |f| {
                all_method_ids
                    .get(&(f.module, f.imp_idx, f.meth_idx))
                    .copied()
            },
            &mut meta.methods,
            &mut meta.owned_method_params,
        );
        meta.select_owned_cfg(&mir.functions, &mir.impls);
        let mut map_descriptors = MapDescriptorCache::default();

        for (idx, f) in mir.functions.iter().enumerate() {
            let Some(func_id) = meta.fn_ids[idx] else {
                continue;
            };
            compile_user_fn(
                &mut jit_mod,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                f,
                &meta,
                &rt_funcs,
                &decl.const_values,
                &mut traps,
                StringSource::Jit(&mut string_pool),
                &mut map_descriptors,
                ptr_ty,
            )?;
        }

        for (func_id, m) in decl.method_entries {
            compile_user_fn(
                &mut jit_mod,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                m,
                &meta,
                &rt_funcs,
                &decl.const_values,
                &mut traps,
                StringSource::Jit(&mut string_pool),
                &mut map_descriptors,
                ptr_ty,
            )?;
        }

        for (display_name, func_id, test) in decl.selected_tests {
            let native = compile_test_fn(
                &mut jit_mod,
                &mut ctx,
                &mut builder_ctx,
                func_id,
                test,
                &meta,
                &rt_funcs,
                &mut traps,
                &mut string_pool,
                &mut map_descriptors,
                ptr_ty,
            )
            .map_err(|err| {
                builder_ctx = FunctionBuilderContext::new();
                test_compile_failure(modules[m_idx].1, test, &err)
            });
            test_func_ids.push((display_name, func_id));
            native_tests.push(native);
        }
    }

    jit_mod
        .finalize_definitions()
        .map_err(|e| format!("failed to finalize multi-module JIT definitions: {e}"))?;

    let compile_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    let sources: Vec<&SourceFile> = modules.iter().map(|(_, s, _)| *s).collect();
    // Modules arrive dependencies first: the entry module is the program.
    let _args = ProgramArgs::set(sources.last().map_or("", |s| s.name()));

    let mut outcomes = Vec::with_capacity(test_func_ids.len());
    for ((name, func_id), native) in test_func_ids.into_iter().zip(native_tests) {
        // A test that did not compile fails alone; the others still run (LANG-10).
        let native = match native {
            Ok(native) => native,
            Err(diagnostic) => {
                outcomes.push(TestOutcome {
                    name,
                    passed: false,
                    duration_ms: 0.0,
                    diagnostic: Some(diagnostic),
                });
                continue;
            }
        };
        let code_ptr = jit_mod.get_finalized_function(func_id);
        #[allow(unsafe_code)]
        let test_fn: extern "C" fn() -> i64 = unsafe {
            // SAFETY: `func_id` was declared with signature `() -> I64` and finalized by `jit_mod`.
            std::mem::transmute(code_ptr)
        };

        clear_trap_state();
        avocet_rt::prepare_map_counters_for_jit_test();
        let jit_scope = avocet_rt::JitAllocScope::enter();
        let run_start = Instant::now();
        let _ = test_fn();
        let duration_ms = run_start.elapsed().as_secs_f64() * 1000.0;
        avocet_rt::dump_map_counters_if_requested(Some(&name));
        let audit = jit_scope.reclaim_and_finish();
        let trap = take_trap();
        check_jit_audit(&name, &audit, trap.is_some(), native)?;

        let diagnostic = trap.map(|(trap_id, cs)| traps.to_diagnostic_multi(&sources, trap_id, cs));
        let passed = diagnostic.is_none();
        outcomes.push(TestOutcome {
            name,
            passed,
            duration_ms,
            diagnostic,
        });
    }

    drop(string_pool);
    // Every test has returned and its allocation scope reclaimed its objects.
    #[allow(unsafe_code)]
    unsafe {
        jit_mod.0.free_memory()
    };

    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    Ok(TestRunReport {
        outcomes,
        compile_ms,
        total_ms,
    })
}

fn register_runtime_symbols(jit_builder: &mut JITBuilder) {
    jit_builder.symbol(
        "avocet_rt_set_call_site",
        avocet_rt_set_call_site as *const u8,
    );
    jit_builder.symbol(
        "avocet_record_clamp_context",
        avocet_rt::aot::avocet_record_clamp_context as *const u8,
    );
    jit_builder.symbol(
        "avocet_record_pool_exhaustion_context",
        avocet_rt::aot::avocet_record_pool_exhaustion_context as *const u8,
    );
    jit_builder.symbol("avocet_rt_trap", avocet_rt_trap as *const u8);
    jit_builder.symbol("avocet_rt_has_trap", avocet_rt_has_trap as *const u8);
    jit_builder.symbol(
        "avocet_record_shift_context",
        avocet_rt::aot::avocet_record_shift_context as *const u8,
    );
    // FFI-8: callback traps raised inside the runtime reach the running test.
    avocet_rt::callback::set_trap_hooks(avocet_rt_trap, avocet_rt_has_trap);

    // Perceus `avocet-rt` core allocator & RC / FBIP symbols
    jit_builder.symbol("avocet_alloc", avocet_alloc as *const u8);
    jit_builder.symbol("avocet_dup", avocet_dup as *const u8);
    jit_builder.symbol("avocet_drop", avocet_drop as *const u8);
    jit_builder.symbol("avocet_str_drop", avocet_rt::avocet_str_drop as *const u8);
    jit_builder.symbol("avocet_list_drop", avocet_rt::avocet_list_drop as *const u8);
    jit_builder.symbol(
        "avocet_list_drop_str",
        avocet_rt::avocet_list_drop_str as *const u8,
    );
    jit_builder.symbol(
        "avocet_list_drop_lists",
        avocet_rt::avocet_list_drop_lists as *const u8,
    );
    jit_builder.symbol(
        "avocet_list_drop_boxed",
        avocet_rt::avocet_list_drop_boxed as *const u8,
    );
    jit_builder.symbol(
        "avocet_list_dup_elems",
        avocet_rt::avocet_list_dup_elems as *const u8,
    );
    jit_builder.symbol(
        "avocet_list_replace",
        avocet_rt::avocet_list_replace as *const u8,
    );
    jit_builder.symbol(
        "avocet_drop_deferred",
        avocet_rt::avocet_drop_deferred as *const u8,
    );
    jit_builder.symbol(
        "avocet_enqueue_deferred_child",
        avocet_rt::avocet_enqueue_deferred_child as *const u8,
    );
    jit_builder.symbol(
        "avocet_drop_reuse_sized",
        avocet_rt::avocet_drop_reuse_sized as *const u8,
    );
    jit_builder.symbol("avocet_alloc_at", avocet_alloc_at as *const u8);
    jit_builder.symbol("avocet_promote_atomic", avocet_promote_atomic as *const u8);

    // Perceus `avocet-rt` strings, lists, and tagged unions
    jit_builder.symbol("avocet_str_new", avocet_str_new as *const u8);
    jit_builder.symbol("avocet_str_len", avocet_str_len as *const u8);
    jit_builder.symbol("avocet_str_eq", avocet_str_eq as *const u8);
    jit_builder.symbol("avocet_str_concat", avocet_str_concat as *const u8);
    jit_builder.symbol(
        "avocet_str_append_owned",
        avocet_str_append_owned as *const u8,
    );
    jit_builder.symbol(
        "avocet_aot_print_str",
        avocet_rt::avocet_aot_print_str as *const u8,
    );
    jit_builder.symbol(
        "avocet_aot_print_i64",
        avocet_rt::avocet_aot_print_i64 as *const u8,
    );
    jit_builder.symbol(
        "avocet_aot_print_f64",
        avocet_rt::avocet_aot_print_f64 as *const u8,
    );
    jit_builder.symbol(
        "avocet_aot_print_bool",
        avocet_rt::avocet_aot_print_bool as *const u8,
    );
    jit_builder.symbol("avocet_str_from_i64", avocet_str_from_i64 as *const u8);
    jit_builder.symbol("avocet_str_from_f64", avocet_str_from_f64 as *const u8);
    jit_builder.symbol("avocet_str_from_bool", avocet_str_from_bool as *const u8);
    jit_builder.symbol("avocet_str_contains", avocet_str_contains as *const u8);
    jit_builder.symbol(
        "avocet_str_starts_with",
        avocet_str_starts_with as *const u8,
    );
    jit_builder.symbol("avocet_list_new", avocet_list_new as *const u8);
    jit_builder.symbol(
        "avocet_list_new_layout",
        avocet_list_new_layout as *const u8,
    );
    jit_builder.symbol("avocet_list_push", avocet_list_push as *const u8);
    jit_builder.symbol(
        "avocet_list_push_bytes",
        avocet_list_push_bytes as *const u8,
    );
    jit_builder.symbol(
        "avocet_list_insert_bytes",
        avocet_list_insert_bytes as *const u8,
    );
    jit_builder.symbol(
        "avocet_list_remove_bytes",
        avocet_list_remove_bytes as *const u8,
    );
    jit_builder.symbol(
        "avocet_trap_list_bounds",
        crate::runtime::jit_list_bounds as *const u8,
    );
    jit_builder.symbol("avocet_list_len", avocet_list_len as *const u8);
    jit_builder.symbol("avocet_list_get", avocet_list_get as *const u8);
    jit_builder.symbol("avocet_list_get_bytes", avocet_list_get_bytes as *const u8);
    jit_builder.symbol("avocet_list_set", avocet_list_set as *const u8);
    jit_builder.symbol("avocet_list_set_bytes", avocet_list_set_bytes as *const u8);
    jit_builder.symbol("avocet_tagged_alloc", avocet_tagged_alloc as *const u8);
    jit_builder.symbol("avocet_tagged_new1", avocet_tagged_new1 as *const u8);
    jit_builder.symbol("avocet_tagged_tag", avocet_tagged_tag as *const u8);
    jit_builder.symbol("avocet_tagged_field", avocet_tagged_field as *const u8);
    // Hardware SIMD `std.par` kernels (Week 37)
    jit_builder.symbol("avocet_par_alloc_list", avocet_par_alloc_list as *const u8);
    jit_builder.symbol(
        "avocet_par_alloc_list_layout",
        avocet_par_alloc_list_layout as *const u8,
    );
    jit_builder.symbol(
        "avocet_par_scale_add_f64",
        avocet_par_scale_add_f64 as *const u8,
    );
    jit_builder.symbol(
        "avocet_par_scale_add_f32",
        avocet_par_scale_add_f32 as *const u8,
    );
    jit_builder.symbol(
        "avocet_par_map_affine_f64",
        avocet_par_map_affine_f64 as *const u8,
    );
    jit_builder.symbol(
        "avocet_par_zip_binop_f64",
        avocet_par_zip_binop_f64 as *const u8,
    );
    jit_builder.symbol(
        "avocet_par_reduce_sum_f64",
        avocet_par_reduce_sum_f64 as *const u8,
    );
    jit_builder.symbol(
        "avocet_par_reduce_sum_f32",
        avocet_par_reduce_sum_f32 as *const u8,
    );
    jit_builder.symbol(
        "avocet_par_reduce_sum_i64",
        avocet_par_reduce_sum_i64 as *const u8,
    );
    jit_builder.symbol("avocet_par_dot_f64", avocet_par_dot_f64 as *const u8);
    // RFC-0004 C FFI runtime (Week 42)
    jit_builder.symbol(
        "avocet_str_from_c",
        avocet_rt::avocet_str_from_c as *const u8,
    );
    jit_builder.symbol("avocet_c_strlen", avocet_rt::avocet_c_strlen as *const u8);
    jit_builder.symbol("avocet_py_arg", avocet_rt::avocet_py_arg as *const u8);
    jit_builder.symbol("avocet_py_call", avocet_rt::avocet_py_call as *const u8);
    jit_builder.symbol(
        "avocet_py_getattr",
        avocet_rt::avocet_py_getattr as *const u8,
    );
    jit_builder.symbol(
        "avocet_py_convert",
        avocet_rt::avocet_py_convert as *const u8,
    );
    jit_builder.symbol("avocet_py_len", avocet_rt::avocet_py_len as *const u8);
    jit_builder.symbol(
        "avocet_py_as_buffer",
        avocet_rt::avocet_py_as_buffer as *const u8,
    );
    jit_builder.symbol(
        "avocet_py_as_writable_buffer",
        avocet_rt::avocet_py_as_writable_buffer as *const u8,
    );
    jit_builder.symbol(
        "avocet_py_to_dlpack",
        avocet_rt::avocet_py_to_dlpack as *const u8,
    );
    jit_builder.symbol(
        "avocet_py_from_dlpack",
        avocet_rt::avocet_py_from_dlpack as *const u8,
    );
    jit_builder.symbol(
        "avocet_py_dlpack_to_list",
        avocet_rt::avocet_py_dlpack_to_list as *const u8,
    );
    jit_builder.symbol(
        "avocet_py_available",
        avocet_rt::avocet_py_available as *const u8,
    );
    jit_builder.symbol(
        "avocet_py_free_threaded",
        avocet_rt::avocet_py_free_threaded as *const u8,
    );
    jit_builder.symbol(
        "avocet_py_version",
        avocet_rt::avocet_py_version as *const u8,
    );
    jit_builder.symbol(
        "avocet_py_err_message",
        avocet_rt::avocet_py_err_message as *const u8,
    );
    jit_builder.symbol(
        "avocet_py_err_type",
        avocet_rt::avocet_py_err_type as *const u8,
    );
    jit_builder.symbol("avocet_pin_enter", avocet_rt::avocet_pin_enter as *const u8);
    jit_builder.symbol("avocet_pin_exit", avocet_rt::avocet_pin_exit as *const u8);
    for f in avocet_rt::CORE_FNS {
        jit_builder.symbol(f.name, f.addr);
    }
    jit_builder.symbol(
        "avocet_task_take_trap",
        crate::runtime::take_task_trap as *const u8,
    );
    jit_builder.symbol(
        "avocet_task_restore_trap",
        crate::runtime::restore_task_trap as *const u8,
    );
}

fn declare_import<M: Module>(
    module: &mut M,
    name: &str,
    params: &[Type],
    ret: Option<Type>,
) -> Result<FuncId, String> {
    let mut sig = module.make_signature();
    for &p in params {
        sig.params.push(AbiParam::new(p));
    }
    if let Some(r) = ret {
        sig.returns.push(AbiParam::new(r));
    }
    module
        .declare_function(name, Linkage::Import, &sig)
        .map_err(|e| format!("failed to import {name}: {e}"))
}

pub(crate) fn declare_runtime_funcs<M: Module>(
    module: &mut M,
    is_aot: bool,
    enable_gpu: bool,
    show_test_stdout: bool,
) -> Result<RtFuncs, String> {
    let i64t = types::I64;
    let f64t = types::F64;
    let (set_cs_name, trap_name, has_trap_name) = if is_aot {
        (
            "avocet_aot_set_call_site",
            "avocet_aot_trap",
            "avocet_aot_has_trap",
        )
    } else {
        (
            "avocet_rt_set_call_site",
            "avocet_rt_trap",
            "avocet_rt_has_trap",
        )
    };
    let mut print = |symbol, ty| {
        if is_aot || show_test_stdout {
            declare_import(module, symbol, &[ty, i64t], None).map(Some)
        } else {
            Ok(None)
        }
    };
    let print_str = print("avocet_aot_print_str", i64t)?;
    let print_i64 = print("avocet_aot_print_i64", i64t)?;
    let print_f64 = print("avocet_aot_print_f64", f64t)?;
    let print_bool = print("avocet_aot_print_bool", i64t)?;
    Ok(RtFuncs {
        set_call_site: declare_import(module, set_cs_name, &[i64t], None)?,
        trap: declare_import(module, trap_name, &[i64t], None)?,
        has_trap: declare_import(module, has_trap_name, &[], Some(i64t))?,
        record_shift_context: declare_import(
            module,
            "avocet_record_shift_context",
            &[i64t, i64t, i64t, i64t],
            None,
        )?,
        record_clamp_context: declare_import(
            module,
            "avocet_record_clamp_context",
            &[i64t, i64t, i64t],
            None,
        )?,
        record_pool_exhaustion_context: declare_import(
            module,
            "avocet_record_pool_exhaustion_context",
            &[i64t, i64t],
            None,
        )?,
        print_str,
        print_i64,
        print_f64,
        print_bool,
        alloc: declare_import(module, "avocet_alloc", &[i64t, i64t], Some(i64t))?,
        dup: declare_import(module, "avocet_dup", &[i64t], None)?,
        drop: declare_import(module, "avocet_drop", &[i64t, i64t, i64t], Some(types::I8))?,
        str_drop: declare_import(module, "avocet_str_drop", &[i64t], Some(types::I8))?,
        list_drop: declare_import(module, "avocet_list_drop", &[i64t], Some(types::I8))?,
        list_drop_str: declare_import(module, "avocet_list_drop_str", &[i64t], Some(types::I8))?,
        list_drop_lists: declare_import(
            module,
            "avocet_list_drop_lists",
            &[i64t, types::I8],
            Some(types::I8),
        )?,
        list_drop_boxed: declare_import(
            module,
            "avocet_list_drop_boxed",
            &[i64t, i64t, i64t],
            Some(types::I8),
        )?,
        list_dup_elems: declare_import(module, "avocet_list_dup_elems", &[i64t], None)?,
        list_replace: declare_import(
            module,
            "avocet_list_replace",
            &[i64t, i64t, i64t],
            Some(i64t),
        )?,
        drop_deferred: declare_import(
            module,
            "avocet_drop_deferred",
            &[i64t, i64t, i64t, i64t],
            Some(types::I8),
        )?,
        enqueue_deferred_child: declare_import(
            module,
            "avocet_enqueue_deferred_child",
            &[i64t, i64t, i64t, i64t],
            None,
        )?,
        drop_reuse: declare_import(
            module,
            "avocet_drop_reuse_sized",
            &[i64t, i64t, i64t],
            Some(i64t),
        )?,
        alloc_at: declare_import(module, "avocet_alloc_at", &[i64t, i64t, i64t], Some(i64t))?,
        promote_atomic: declare_import(module, "avocet_promote_atomic", &[i64t], None)?,
        str_new: declare_import(module, "avocet_str_new", &[i64t, i64t], Some(i64t))?,
        str_len: declare_import(module, "avocet_str_len", &[i64t], Some(i64t))?,
        map_len: declare_import(module, "avocet_map_len", &[i64t], Some(i64t))?,
        str_eq: declare_import(module, "avocet_str_eq", &[i64t, i64t], Some(i64t))?,
        str_concat: declare_import(module, "avocet_str_concat", &[i64t, i64t], Some(i64t))?,
        str_append_owned: declare_import(
            module,
            "avocet_str_append_owned",
            &[i64t, i64t],
            Some(i64t),
        )?,
        str_from_i64: declare_import(module, "avocet_str_from_i64", &[i64t], Some(i64t))?,
        str_from_f64: declare_import(module, "avocet_str_from_f64", &[f64t], Some(i64t))?,
        str_from_bool: declare_import(module, "avocet_str_from_bool", &[i64t], Some(i64t))?,
        str_contains: declare_import(module, "avocet_str_contains", &[i64t, i64t], Some(i64t))?,
        str_starts_with: declare_import(
            module,
            "avocet_str_starts_with",
            &[i64t, i64t],
            Some(i64t),
        )?,
        list_new: declare_import(module, "avocet_list_new", &[i64t], Some(i64t))?,
        list_new_layout: declare_import(
            module,
            "avocet_list_new_layout",
            &[i64t, i64t],
            Some(i64t),
        )?,
        list_push: declare_import(module, "avocet_list_push", &[i64t, i64t], None)?,
        list_push_bytes: declare_import(
            module,
            "avocet_list_push_bytes",
            &[i64t, i64t, i64t],
            None,
        )?,
        list_bounds: declare_import(
            module,
            "avocet_trap_list_bounds",
            &[i64t, i64t, types::I32, types::I32],
            None,
        )?,
        list_len: declare_import(module, "avocet_list_len", &[i64t], Some(i64t))?,
        list_get: declare_import(module, "avocet_list_get", &[i64t, i64t], Some(i64t))?,
        list_get_bytes: declare_import(
            module,
            "avocet_list_get_bytes",
            &[i64t, i64t, i64t, i64t],
            None,
        )?,
        list_set: declare_import(module, "avocet_list_set", &[i64t, i64t, i64t], None)?,
        list_set_bytes: declare_import(
            module,
            "avocet_list_set_bytes",
            &[i64t, i64t, i64t, i64t],
            None,
        )?,
        tagged_alloc: declare_import(module, "avocet_tagged_alloc", &[i64t, i64t], Some(i64t))?,
        tagged_new1: declare_import(module, "avocet_tagged_new1", &[i64t, i64t], Some(i64t))?,
        tagged_tag: declare_import(module, "avocet_tagged_tag", &[i64t], Some(i64t))?,
        tagged_field: declare_import(module, "avocet_tagged_field", &[i64t, i64t], Some(i64t))?,
        par_alloc_list: declare_import(module, "avocet_par_alloc_list", &[i64t], Some(i64t))?,
        par_alloc_list_layout: declare_import(
            module,
            "avocet_par_alloc_list_layout",
            &[i64t, i64t],
            Some(i64t),
        )?,
        gpu_dispatch: if enable_gpu {
            Some(declare_import(
                module,
                "avocet_aot_gpu_dispatch",
                &[i64t; 4],
                Some(i64t),
            )?)
        } else {
            None
        },
        gpu_scale_add_f64: enable_gpu
            .then(|| {
                declare_import(
                    module,
                    "avocet_aot_par_scale_add_f64",
                    &[i64t, i64t, f64t],
                    Some(i64t),
                )
            })
            .transpose()?,
        gpu_scale_add_f32: enable_gpu
            .then(|| {
                declare_import(
                    module,
                    "avocet_aot_par_scale_add_f32",
                    &[i64t, i64t, types::F32],
                    Some(i64t),
                )
            })
            .transpose()?,
        gpu_map_affine_f64: enable_gpu
            .then(|| {
                declare_import(
                    module,
                    "avocet_aot_par_map_affine_f64",
                    &[i64t, f64t, f64t],
                    Some(i64t),
                )
            })
            .transpose()?,
        par_scale_add_f64: declare_import(
            module,
            "avocet_par_scale_add_f64",
            &[i64t, i64t, f64t],
            Some(i64t),
        )?,
        par_scale_add_f32: declare_import(
            module,
            "avocet_par_scale_add_f32",
            &[i64t, i64t, types::F32],
            Some(i64t),
        )?,
        par_map_affine_f64: declare_import(
            module,
            "avocet_par_map_affine_f64",
            &[i64t, f64t, f64t],
            Some(i64t),
        )?,
        par_zip_binop_f64: declare_import(
            module,
            "avocet_par_zip_binop_f64",
            &[i64t, i64t, i64t],
            Some(i64t),
        )?,
        par_reduce_sum_f64: declare_import(
            module,
            "avocet_par_reduce_sum_f64",
            &[i64t, f64t],
            Some(f64t),
        )?,
        par_reduce_sum_f32: declare_import(
            module,
            "avocet_par_reduce_sum_f32",
            &[i64t, types::F32],
            Some(types::F32),
        )?,
        par_dot_f64: declare_import(
            module,
            "avocet_par_dot_f64",
            &[i64t, i64t, f64t],
            Some(f64t),
        )?,
        str_from_c: declare_import(module, "avocet_str_from_c", &[i64t], Some(i64t))?,
        c_strlen: declare_import(module, "avocet_c_strlen", &[i64t], Some(i64t))?,
        py_arg: declare_import(module, "avocet_py_arg", &[i64t, i64t], Some(i64t))?,
        py_call: declare_import(
            module,
            "avocet_py_call",
            &[i64t, i64t, i64t, i64t, i64t],
            Some(i64t),
        )?,
        py_getattr: declare_import(module, "avocet_py_getattr", &[i64t, i64t], Some(i64t))?,
        py_convert: declare_import(module, "avocet_py_convert", &[i64t, i64t], Some(i64t))?,
        py_len: declare_import(module, "avocet_py_len", &[i64t], Some(i64t))?,
        py_as_buffer: declare_import(module, "avocet_py_as_buffer", &[i64t, i64t], Some(i64t))?,
        py_as_writable_buffer: declare_import(
            module,
            "avocet_py_as_writable_buffer",
            &[i64t, i64t],
            Some(i64t),
        )?,
        py_to_dlpack: declare_import(module, "avocet_py_to_dlpack", &[i64t, i64t], Some(i64t))?,
        py_from_dlpack: declare_import(module, "avocet_py_from_dlpack", &[i64t], Some(i64t))?,
        py_dlpack_to_list: declare_import(
            module,
            "avocet_py_dlpack_to_list",
            &[i64t, i64t],
            Some(i64t),
        )?,
        py_available: declare_import(module, "avocet_py_available", &[], Some(types::I8))?,
        py_free_threaded: declare_import(module, "avocet_py_free_threaded", &[], Some(types::I8))?,
        py_version: declare_import(module, "avocet_py_version", &[], Some(i64t))?,
        py_err_message: declare_import(module, "avocet_py_err_message", &[i64t], Some(i64t))?,
        py_err_type: declare_import(module, "avocet_py_err_type", &[i64t], Some(i64t))?,
        pin_enter: declare_import(module, "avocet_pin_enter", &[i64t], None)?,
        pin_exit: declare_import(module, "avocet_pin_exit", &[i64t], Some(types::I8))?,
        core: avocet_rt::CORE_FNS
            .iter()
            .map(|f| {
                let abi = |a: &avocet_rt::CoreAbi| match a {
                    avocet_rt::CoreAbi::I64 => i64t,
                    avocet_rt::CoreAbi::I32 => types::I32,
                    avocet_rt::CoreAbi::F64 => f64t,
                };
                let params: Vec<Type> = f.params.iter().map(abi).collect();
                declare_import(module, f.name, &params, f.ret.as_ref().map(abi))
            })
            .collect::<Result<_, _>>()?,
    })
}

/// Returns `true` when `mir_fn` is a pure single-site FBIP functional updater on parameter 0
/// whose fast path contains zero calls, allowing AOT codegen to emit a zero-frame `$unique`
/// leaf specialization (`avocet_fn_<id>_<name>_unique`) for uniquely-owned callers.
pub(crate) fn is_leaf_fbip_candidate(mir_fn: &MirFn) -> bool {
    if !mir_fn.contracts.is_empty()
        || mir_fn.sig.params.is_empty()
        || mir_fn.sig.params.iter().any(|p| p.is_mut)
        || mir_fn.cfg.rc_stats().reuse_sites != 1
        || mir_fn.cfg.blocks.len() != 4
    {
        return false;
    }
    let Some(param0) = mir_fn.cfg.params.first() else {
        return false;
    };
    let bb0 = &mir_fn.cfg.blocks[0];
    let Some(MirInst::Assign {
        place: tok_place,
        rvalue:
            MirRvalue::DropReuse {
                place: MirPlace::Local { id: old_id, .. },
                ..
            },
        ..
    }) = bb0.insts.last()
    else {
        return false;
    };
    if *old_id != param0.local {
        return false;
    }
    let MirTerminator::SwitchReuse {
        token: MirOperand::Place(sw_place),
        reuse_bb,
        ..
    } = &bb0.terminator
    else {
        return false;
    };
    if sw_place != tok_place {
        return false;
    }
    let fast_bb = &mir_fn.cfg.blocks[reuse_bb.0];
    let MirTerminator::Goto { target: merge_id } = fast_bb.terminator else {
        return false;
    };
    let merge_bb = &mir_fn.cfg.blocks[merge_id.0];
    if !matches!(merge_bb.terminator, MirTerminator::Return { .. }) {
        return false;
    }
    // The hot path remains call-free; checked arithmetic may branch to a cold trap.
    let block_is_call_free = |insts: &[MirInst]| {
        insts.iter().all(|inst| {
            matches!(
                inst,
                MirInst::Assign {
                    rvalue: MirRvalue::Use(_)
                        | MirRvalue::Binary { .. }
                        | MirRvalue::DropReuse { .. }
                        | MirRvalue::AllocAt { token: Some(_), .. },
                    ..
                }
            )
        })
    };
    block_is_call_free(&bb0.insts)
        && block_is_call_free(&fast_bb.insts)
        && block_is_call_free(&merge_bb.insts)
}

/// Compiles a call-free hot-path `$unique` specialization (with cold arithmetic traps) of a validated
/// single-site FBIP updater (`is_leaf_fbip_candidate`). Dispatched only when the caller statically
/// proves parameter 0 has unique ownership (`rc == 0`, `ThreadLocal`, unpinned).
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_fbip_unique_leaf_fn<M: Module>(
    module: &mut M,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    func_id: FuncId,
    mir_fn: &MirFn,
    meta: &ProgramMeta<'_>,
    rt_funcs: &RtFuncs,
    traps: &mut TrapTable,
    string_data_ids: &HashMap<String, DataId>,
    ptr_ty: Type,
) -> Result<(), String> {
    let cfg: &MirCfgBody = &mir_fn.cfg;
    let ret_clif_ty = clif_val_ty(&cfg.return_type);

    ctx.clear();
    ctx.func.signature = module.make_signature();
    for p in &mir_fn.sig.params {
        let param_ty = if p.is_mut { ptr_ty } else { clif_val_ty(&p.ty) };
        ctx.func.signature.params.push(AbiParam::new(param_ty));
    }
    ctx.func.signature.returns.push(AbiParam::new(ret_clif_ty));

    let mut local_strings = StringSource::Aot(string_data_ids).bind_in_func(module, &mut ctx.func);
    let riscv64 = module.isa().name() == "riscv64";
    let trap = module.declare_func_in_func(rt_funcs.trap, &mut ctx.func);

    let bb0 = &cfg.blocks[0];
    let MirInst::Assign {
        place: tok_place,
        rvalue: MirRvalue::DropReuse { place: old_p, .. },
        ..
    } = bb0.insts.last().expect("validated leaf FBIP")
    else {
        unreachable!();
    };
    let MirTerminator::SwitchReuse { reuse_bb, .. } = &bb0.terminator else {
        unreachable!();
    };
    let fast_cfg_bb = &cfg.blocks[reuse_bb.0];
    let MirTerminator::Goto { target: merge_id } = fast_cfg_bb.terminator else {
        unreachable!();
    };
    let merge_cfg_bb = &cfg.blocks[merge_id.0];

    {
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
        let entry_bb = builder.create_block();
        builder.append_block_params_for_function_params(entry_bb);

        let mut next_var = 0u32;
        let mut local_vars: HashMap<usize, (Variable, Type, Ty)> = HashMap::new();
        let mut temp_vars: HashMap<usize, (Variable, Type, Ty)> = HashMap::new();
        for l in &cfg.locals {
            let v = Variable::from_u32(next_var);
            next_var += 1;
            let ct = clif_val_ty(&l.ty);
            builder.declare_var(v, ct);
            local_vars.insert(l.id.0, (v, ct, l.ty.clone()));
        }
        for p in &cfg.params {
            local_vars.entry(p.local.0).or_insert_with(|| {
                let v = Variable::from_u32(next_var);
                next_var += 1;
                let ct = clif_val_ty(&p.ty);
                builder.declare_var(v, ct);
                (v, ct, p.ty.clone())
            });
        }
        for t in &cfg.temps {
            let v = Variable::from_u32(next_var);
            next_var += 1;
            let ct = clif_val_ty(&t.ty);
            builder.declare_var(v, ct);
            temp_vars.insert(t.id.0, (v, ct, t.ty.clone()));
        }
        let ret_var = Variable::from_u32(next_var);
        builder.declare_var(ret_var, ret_clif_ty);

        builder.switch_to_block(entry_bb);
        let entry_params: Vec<Value> = builder.block_params(entry_bb).to_vec();
        for (idx, p) in cfg.params.iter().enumerate() {
            if let Some(&(v, _, _)) = local_vars.get(&p.local.0) {
                builder.def_var(v, entry_params[idx]);
            }
        }

        let eval_place = |builder: &mut FunctionBuilder<'_>,
                          place: &MirPlace,
                          local_vars: &HashMap<usize, (Variable, Type, Ty)>,
                          temp_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Result<(Value, Ty), String> {
            match place {
                MirPlace::Local { id, .. } => {
                    let (v, _, ref ty) = local_vars[&id.0];
                    Ok((builder.use_var(v), ty.clone()))
                }
                MirPlace::Temp(tid) => {
                    let (v, _, ref ty) = temp_vars[&tid.0];
                    Ok((builder.use_var(v), ty.clone()))
                }
                MirPlace::ReturnSlot => Ok((builder.use_var(ret_var), cfg.return_type.clone())),
                MirPlace::Field { base, field } => {
                    let (base_ptr, base_ty) = match base.as_ref() {
                        MirPlace::Local { id, .. } => {
                            let (v, _, ref ty) = local_vars[&id.0];
                            (builder.use_var(v), ty.clone())
                        }
                        MirPlace::Temp(tid) => {
                            let (v, _, ref ty) = temp_vars[&tid.0];
                            (builder.use_var(v), ty.clone())
                        }
                        other => {
                            return Err(format!("nested FBIP field base unsupported: {other}"));
                        }
                    };
                    let sname = target_type_name(&base_ty);
                    let (field_offset, fty) = meta
                        .record_slot(&base_ty, field)
                        .ok_or_else(|| format!("unknown field '{sname}.{field}' in FBIP"))?;
                    let offset = field_offset as i32;
                    let val = load_layout_value(&mut *builder, base_ptr, offset, &fty);
                    Ok((val, fty.clone()))
                }
                MirPlace::Index { .. } => Err("index place unsupported in FBIP CFG".to_string()),
            }
        };

        let eval_op = |builder: &mut FunctionBuilder<'_>,
                       op: &MirOperand,
                       strings: &mut LocalStringSource<'_>,
                       local_vars: &HashMap<usize, (Variable, Type, Ty)>,
                       temp_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Result<(Value, Ty), String> {
            match op {
                MirOperand::Place(p) => eval_place(builder, p, local_vars, temp_vars),
                MirOperand::ConstInt(s) => Ok((
                    builder.ins().iconst(types::I64, parse_int_literal(s)?),
                    Ty::I64,
                )),
                MirOperand::ConstFloat(s) => Ok((
                    builder.ins().f64const(parse_float_literal::<f64>(s)?),
                    Ty::F64,
                )),
                MirOperand::ConstFloat32(s) => Ok((
                    builder.ins().f32const(parse_float_literal::<f32>(s)?),
                    Ty::F32,
                )),
                MirOperand::ConstBool(b) => {
                    Ok((builder.ins().iconst(types::I64, i64::from(*b)), Ty::Bool))
                }
                MirOperand::ConstNone | MirOperand::ConstUnit => {
                    Ok((builder.ins().iconst(types::I64, 0), Ty::I64))
                }
                MirOperand::ConstStr(s) => {
                    let pv = strings.emit_static_string(builder, ptr_ty, s)?;
                    Ok((pv, Ty::Str))
                }
                other => Err(format!("unsupported operand in unique FBIP leaf: {other}")),
            }
        };

        // Mutate uniquely owned fields in-place; only arithmetic failure needs a cold call.
        let (old_ptr, _) = eval_place(&mut builder, old_p, &local_vars, &temp_vars)?;
        if let MirPlace::Temp(tid) = tok_place {
            builder.def_var(temp_vars[&tid.0].0, old_ptr);
        }
        for inst in bb0.insts[..bb0.insts.len() - 1]
            .iter()
            .chain(fast_cfg_bb.insts.iter())
            .chain(merge_cfg_bb.insts.iter())
        {
            if let MirInst::Assign {
                place,
                rvalue,
                span,
            } = inst
            {
                let val = match rvalue {
                    MirRvalue::Use(op) => {
                        eval_op(
                            &mut builder,
                            op,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?
                        .0
                    }
                    MirRvalue::Binary { op, left, right } => {
                        let (lv, lty) = eval_op(
                            &mut builder,
                            left,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        let (rv, _) = eval_op(
                            &mut builder,
                            right,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        if lty.is_int() {
                            let id = traps.register_integer_overflow(*span, lty.to_string());
                            let overflow = traps.aot_operand(id);
                            let division = if matches!(op, BinaryOp::Div | BinaryOp::Mod) {
                                let id = traps.register_division_by_zero(*span);
                                Some(traps.aot_operand(id))
                            } else {
                                None
                            };
                            emit_checked_integer_binop(
                                &mut builder,
                                trap,
                                riscv64,
                                ret_clif_ty,
                                *op,
                                lv,
                                rv,
                                lty == Ty::U64,
                                Some(overflow),
                                division,
                            )
                        } else {
                            emit_cfg_binop(&mut builder, *op, lv, rv, lty.is_float())?
                        }
                    }
                    MirRvalue::AllocAt {
                        type_name, fields, ..
                    } => {
                        let record_ty = jit_ownership::cfg_place_ty(cfg, meta, place)
                            .unwrap_or_else(|| Ty::Named {
                                name: type_name.clone(),
                                args: Vec::new(),
                            });
                        for (fname, fop) in fields {
                            let (fval, _) = eval_op(
                                &mut builder,
                                fop,
                                &mut local_strings,
                                &local_vars,
                                &temp_vars,
                            )?;
                            if let Some((offset, field_ty)) = meta.record_slot(&record_ty, fname) {
                                store_layout_value(
                                    &mut builder,
                                    fval,
                                    old_ptr,
                                    offset as i32,
                                    &field_ty,
                                );
                            }
                        }
                        old_ptr
                    }
                    other => {
                        return Err(format!("unexpected rvalue in unique FBIP leaf: {other}"));
                    }
                };
                match place {
                    MirPlace::Local { id, .. } => builder.def_var(local_vars[&id.0].0, val),
                    MirPlace::Temp(tid) => builder.def_var(temp_vars[&tid.0].0, val),
                    MirPlace::ReturnSlot => builder.def_var(ret_var, val),
                    other => {
                        return Err(format!("unexpected target in unique FBIP leaf: {other}"));
                    }
                }
            }
        }
        match &merge_cfg_bb.terminator {
            MirTerminator::Return { value: Some(v) } => {
                let (rv, _) =
                    eval_op(&mut builder, v, &mut local_strings, &local_vars, &temp_vars)?;
                builder.ins().return_(&[rv]);
            }
            _ => {
                builder.ins().return_(&[old_ptr]);
            }
        }

        builder.seal_all_blocks();
        builder.finalize();
    }

    module.define_function(func_id, ctx).map_err(|e| {
        format!(
            "failed to compile AOT unique FBIP leaf '{}': {e}",
            mir_fn.sig.name
        )
    })
}

/// Compiles a function whose Week 19 CFG MIR contains Perceus FBIP reuse sites
/// (`DropReuse` + `SwitchReuse` + `AllocAt`) directly to native Cranelift machine code,
/// fusing `DropReuse` + `SwitchReuse` into a single header branch with cold CoW blocks in AOT mode.
/// Whether [`compile_native_cfg_fn`] handles every instruction of `f`, and so whether `f` should
/// take the native FBIP CFG path: it needs reuse sites, no contracts or struct invariant checks, and only the leaf
/// constructs that path implements (scalar arithmetic, struct init/reuse, branches). Anything
/// else ??calls, list literals, comparisons ??goes through the general tree-MIR translator,
/// which allocates fresh instead of reusing in place but supports the whole language.
/// The FBIP body of a function whose only contracts are `requires`: the function without its
/// `requires` checks, when that takes the FBIP CFG path. A tree wrapper checks the clauses and
/// calls it with the arguments it received (see `compile_user_fn`).
pub(crate) fn contracted_fbip_general(f: &MirFn) -> Option<MirFn> {
    if f.contracts.is_empty()
        || f.contracts
            .iter()
            .any(|c| c.kind != avocet_parser::ContractKind::Requires)
    {
        return None;
    }
    let mut body = f.clone();
    body.contracts.clear();
    for block in &mut body.cfg.blocks {
        block.insts.retain(|inst| {
            !matches!(
                inst,
                MirInst::ContractCheck {
                    kind: avocet_mir::ContractCheckKind::Requires,
                    target: None,
                    ..
                }
            )
        });
    }
    use_fbip_cfg_path(&body).then_some(body)
}

pub(crate) fn use_fbip_cfg_path(f: &MirFn) -> bool {
    fn place_ok(p: &MirPlace) -> bool {
        match p {
            MirPlace::Local { .. } | MirPlace::Temp(_) | MirPlace::ReturnSlot => true,
            MirPlace::Field { base, .. } => {
                matches!(**base, MirPlace::Local { .. } | MirPlace::Temp(_))
            }
            MirPlace::Index { .. } => false,
        }
    }
    fn operand_ok(o: &MirOperand) -> bool {
        match o {
            MirOperand::Place(p) => place_ok(p),
            MirOperand::ConstInt(_)
            | MirOperand::ConstFloat(_)
            | MirOperand::ConstFloat32(_)
            | MirOperand::ConstStr(_)
            | MirOperand::ConstBool(_)
            | MirOperand::ConstNone
            | MirOperand::ConstUnit => true,
            _ => false,
        }
    }
    fn rvalue_ok(r: &MirRvalue) -> bool {
        match r {
            MirRvalue::Use(op) => operand_ok(op),
            MirRvalue::Binary { op, left, right } => {
                // `/` and `%` need the general translator's divide-by-zero trap (E3020) and
                // `i64::MIN / -1` overflow unless the divisor is a constant other than 0 and -1.
                let divisor_safe = || match right {
                    MirOperand::ConstInt(v) => v
                        .replace('_', "")
                        .parse::<i64>()
                        .is_ok_and(|n| n != 0 && n != -1),
                    MirOperand::ConstFloat(_) | MirOperand::ConstFloat32(_) => true,
                    _ => false,
                };
                let op_ok = match op {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => true,
                    BinaryOp::Div | BinaryOp::Mod => divisor_safe(),
                    _ => false,
                };
                op_ok && operand_ok(left) && operand_ok(right)
            }
            MirRvalue::DropReuse { place, .. } => place_ok(place),
            MirRvalue::StructInit { fields, .. } => fields.iter().all(|(_, op)| operand_ok(op)),
            MirRvalue::AllocAt { token, fields, .. } => {
                token.as_ref().is_none_or(operand_ok) && fields.iter().all(|(_, op)| operand_ok(op))
            }
            _ => false,
        }
    }
    let cfg = &f.cfg;
    if cfg.rc_stats().reuse_sites == 0 || !f.contracts.is_empty() {
        return false;
    }
    // Sized integers narrower than 64 bits need the general translator's range check (E3021).
    let excluded = |ty: &Ty| {
        matches!(ty, Ty::Tuple(elems) if !elems.is_empty()) || ty.narrow_int_range().is_some()
    };
    if excluded(&cfg.return_type)
        || cfg.params.iter().any(|p| excluded(&p.ty))
        || cfg.locals.iter().any(|l| excluded(&l.ty))
        || cfg.temps.iter().any(|t| excluded(&t.ty))
    {
        return false;
    }
    cfg.blocks.iter().all(|bb| {
        let insts_ok = bb.insts.iter().all(|inst| match inst {
            MirInst::StorageLive { .. }
            | MirInst::StorageDead { .. }
            | MirInst::DeferCleanup { .. } => true,
            // Struct `invariant` checks run only in the general translator.
            MirInst::ContractCheck { .. } => false,
            MirInst::Dup { place, .. }
            | MirInst::Drop { place, .. }
            | MirInst::PromoteAtomic { place, .. } => place_ok(place),
            MirInst::ListMove {
                dst,
                src,
                dst_index,
                src_index,
                ..
            } => place_ok(dst) && place_ok(src) && operand_ok(dst_index) && operand_ok(src_index),
            MirInst::Assign { place, rvalue, .. } => {
                matches!(
                    place,
                    MirPlace::Local { .. } | MirPlace::Temp(_) | MirPlace::ReturnSlot
                ) && rvalue_ok(rvalue)
            }
            _ => false,
        });
        let term_ok = match &bb.terminator {
            MirTerminator::Goto { .. }
            | MirTerminator::Unreachable
            | MirTerminator::Return { value: None } => true,
            MirTerminator::Return { value: Some(v) } => operand_ok(v),
            MirTerminator::SwitchReuse { token, .. } => operand_ok(token),
            MirTerminator::SwitchBool { cond, .. } => operand_ok(cond),
            _ => false,
        };
        insts_ok && term_ok
    })
}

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
        meta,
        rt_funcs,
        traps,
        string_src,
        map_descriptors,
        ptr_ty,
        false,
    )
}

/// The coroutine frame of an async body: the result, the resume state, then every local and
/// temporary. `Id<T>` takes two words, any other value one.
struct AsyncFrameLayout {
    state: i32,
    /// The offsets of the locals, then of the temporaries.
    vars: Vec<i32>,
    size: usize,
}

impl AsyncFrameLayout {
    fn new(cfg: &avocet_mir::MirCfgBody) -> Self {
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

    fn local(&self, cfg: &avocet_mir::MirCfgBody, id: avocet_hir::LocalId) -> Option<i32> {
        let index = cfg.locals.iter().position(|local| local.id == id)?;
        Some(self.vars[index])
    }
}

// The words a spawned task starts with: its result and trap, followed by the captures.
fn frame_var_offset(index: u32) -> i32 {
    16 + (index as i32) * 8
}

/// Allocates an enum box and moves `payloads` into it at the offsets of its release plan. The box
/// starts zeroed, so the one zero word of a literal `none` is a whole `Id<T>?` payload.
fn emit_enum_box_new(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    layout: &avocet_mir::VariantBox,
    tag: i64,
    payloads: &[Value],
) -> Value {
    let tag = builder.ins().iconst(types::I64, tag);
    let words = builder
        .ins()
        .iconst(types::I64, (layout.size / 8 - 1) as i64);
    let call = builder.ins().call(rt.tagged_alloc, &[tag, words]);
    let boxed = builder.inst_results(call)[0];
    for (&value, &(offset, _)) in payloads.iter().zip(&layout.fields) {
        builder
            .ins()
            .store(MemFlags::new(), value, boxed, offset as i32);
    }
    boxed
}

enum MapReadMode<'a> {
    Index {
        missing_trap: i64,
        ret_clif_ty: Type,
    },
    Optional {
        runtime_fn: &'static str,
        result_ty: &'a Ty,
        ret_clif_ty: Type,
    },
}

fn emit_tagged_box_new(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    box_size: i64,
    tag: i64,
    value: Value,
) -> Value {
    let tag = builder.ins().iconst(types::I64, tag);
    if box_size <= 16 {
        let payload = float_to_word(builder, value);
        let call = builder.ins().call(rt.tagged_new1, &[tag, payload]);
        builder.inst_results(call)[0]
    } else {
        let arity = builder.ins().iconst(types::I64, (box_size - 8) / 8);
        let call = builder.ins().call(rt.tagged_alloc, &[tag, arity]);
        let boxed = builder.inst_results(call)[0];
        if builder.func.dfg.value_type(value) == types::I128 {
            builder.ins().store(MemFlags::new(), value, boxed, 8);
        } else {
            let payload = float_to_word(builder, value);
            builder.ins().store(MemFlags::new(), payload, boxed, 8);
        }
        boxed
    }
}

fn emit_map_make_some(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    meta: &ProgramMeta<'_>,
    result_ty: &Ty,
    value: Value,
) -> Value {
    if jit_ffi::is_niche_optional(result_ty) {
        value
    } else {
        let box_size = jit_ownership::tagged_box_size(meta, result_ty).unwrap_or(16);
        emit_tagged_box_new(builder, rt, box_size, 1, value)
    }
}

#[allow(clippy::too_many_arguments)]
const MAP_SLOT_CANARY_LEAD: i64 = 0xA5A5_A5A5_A5A5_A5A5u64 as i64;
const MAP_SLOT_CANARY_TRAIL: i64 = 0x5A5A_5A5A_5A5A_5A5Au64 as i64;

/// Test-only Cranelift stack-slot canary & poisoning mode (`0.1.5-w9`).
/// When unset (default), Map staging slots have zero extra size or instructions.
pub(crate) fn map_slot_canary_enabled() -> bool {
    std::env::var("AVOCET_MAP_SLOT_CANARY").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Allocates a Map value staging stack slot. When `AVOCET_MAP_SLOT_CANARY=1`, surrounds the
/// `layout.size`-byte payload with 8-byte leading/trailing canaries and poisons payload bytes
/// with `0xA5` so over-wide stores, over-wide loads, or runtime overruns are caught immediately.
fn create_map_value_staging_slot(
    builder: &mut FunctionBuilder<'_>,
    layout: &avocet_hir::MemoryLayout,
    ptr_ty: Type,
) -> (Value, bool) {
    if !map_slot_canary_enabled() {
        let (slot_size, slot_align) = (
            layout.size.max(1) as u32,
            layout.align.trailing_zeros() as u8,
        );
        let slot = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            slot_size,
            slot_align,
        ));
        return (builder.ins().stack_addr(ptr_ty, slot, 0), false);
    }
    let payload_off = layout.align.max(8) as u32;
    let total_size = payload_off + (layout.size as u32) + 8;
    let slot_align = layout.align.max(8).trailing_zeros() as u8;
    let slot = builder.create_sized_stack_slot(StackSlotData::new(
        StackSlotKind::ExplicitSlot,
        total_size,
        slot_align,
    ));
    let payload_ptr = builder.ins().stack_addr(ptr_ty, slot, payload_off as i32);
    let lead = builder.ins().iconst(types::I64, MAP_SLOT_CANARY_LEAD);
    let trail = builder.ins().iconst(types::I64, MAP_SLOT_CANARY_TRAIL);
    let poison = builder.ins().iconst(types::I8, 0xA5u8 as i64);
    builder.ins().store(MemFlags::new(), lead, payload_ptr, -8);
    for byte_off in 0..layout.size {
        builder
            .ins()
            .store(MemFlags::new(), poison, payload_ptr, byte_off as i32);
    }
    builder
        .ins()
        .store(MemFlags::new(), trail, payload_ptr, layout.size as i32);
    (payload_ptr, true)
}

fn emit_verify_map_slot_canary(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    payload_ptr: Value,
    payload_size: usize,
    ret_clif_ty: Option<Type>,
) {
    let lead_val = builder
        .ins()
        .load(types::I64, MemFlags::new(), payload_ptr, -8);
    let trail_val = builder.ins().load(
        types::I64,
        MemFlags::new(),
        payload_ptr,
        payload_size as i32,
    );
    let lead_ok = builder
        .ins()
        .icmp_imm(IntCC::Equal, lead_val, MAP_SLOT_CANARY_LEAD);
    let trail_ok = builder
        .ins()
        .icmp_imm(IntCC::Equal, trail_val, MAP_SLOT_CANARY_TRAIL);
    let both_ok = builder.ins().band(lead_ok, trail_ok);
    let ok_bb = builder.create_block();
    let bad_bb = builder.create_block();
    builder.ins().brif(both_ok, ok_bb, &[], bad_bb, &[]);
    builder.switch_to_block(bad_bb);
    let trap_id = builder.ins().iconst(
        types::I64,
        avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
    );
    builder.ins().call(rt.trap, &[trap_id]);
    if let Some(ty) = ret_clif_ty {
        let zero = zero_value(builder, ty);
        builder.ins().return_(&[zero]);
    } else {
        builder.ins().jump(ok_bb, &[]);
    }
    builder.switch_to_block(ok_bb);
}

#[allow(clippy::too_many_arguments)]
fn emit_map_read(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    core_refs: &HashMap<&str, FuncRef>,
    meta: &ProgramMeta<'_>,
    map: Value,
    key: Value,
    value_ty: &Ty,
    mode: MapReadMode<'_>,
    ptr_ty: Type,
) -> Result<Value, String> {
    let plan = meta
        .plan_release(value_ty)
        .map_err(|error| format!("unsupported Map value {error}"))?;
    let layout = &plan.root().layout;
    let (out, canary) = create_map_value_staging_slot(builder, layout, ptr_ty);
    let found_slot =
        builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 1, 0));
    let found_out = builder.ins().stack_addr(ptr_ty, found_slot, 0);
    let runtime_fn = match mode {
        MapReadMode::Index { .. } => "avocet_map_get_owned_v1",
        MapReadMode::Optional { runtime_fn, .. } => runtime_fn,
    };
    let call = builder
        .ins()
        .call(core_refs[runtime_fn], &[map, key, out, found_out]);
    let status = builder.inst_results(call)[0];
    let succeeded = builder.ins().icmp_imm(IntCC::Equal, status, 0);
    let ok = builder.create_block();
    let failed = builder.create_block();
    builder.ins().brif(succeeded, ok, &[], failed, &[]);
    builder.switch_to_block(failed);
    let trap_id = builder.ins().iconst(
        types::I64,
        avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
    );
    builder.ins().call(rt.trap, &[trap_id]);
    let ret_clif_ty = match mode {
        MapReadMode::Index { ret_clif_ty, .. } | MapReadMode::Optional { ret_clif_ty, .. } => {
            ret_clif_ty
        }
    };
    let zero = zero_value(builder, ret_clif_ty);
    builder.ins().return_(&[zero]);
    builder.switch_to_block(ok);
    if canary {
        emit_verify_map_slot_canary(builder, rt, out, layout.size, Some(ret_clif_ty));
    }
    let found = builder.ins().stack_load(types::I8, found_slot, 0);
    match mode {
        MapReadMode::Index { missing_trap, .. } => {
            let present = builder.create_block();
            let absent = builder.create_block();
            builder.ins().brif(found, present, &[], absent, &[]);
            builder.switch_to_block(absent);
            let trap = builder.ins().iconst(types::I64, missing_trap);
            builder.ins().call(rt.trap, &[trap]);
            let zero = zero_value(builder, ret_clif_ty);
            builder.ins().return_(&[zero]);
            builder.switch_to_block(present);
            Ok(load_layout_value(builder, out, 0, value_ty))
        }
        MapReadMode::Optional { result_ty, .. } => {
            let map_result_ty = clif_val_ty(result_ty);
            let has_value = builder.create_block();
            let no_value = builder.create_block();
            let join = builder.create_block();
            builder.append_block_param(join, map_result_ty);
            builder.ins().brif(found, has_value, &[], no_value, &[]);
            builder.switch_to_block(has_value);
            let value = load_layout_value(builder, out, 0, value_ty);
            let some = emit_map_make_some(builder, rt, meta, result_ty, value);
            builder.ins().jump(join, &[some]);
            builder.switch_to_block(no_value);
            let none = zero_value(builder, map_result_ty);
            builder.ins().jump(join, &[none]);
            builder.switch_to_block(join);
            Ok(builder.block_params(join)[0])
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_map_insert_owned(
    builder: &mut FunctionBuilder<'_>,
    rt: &LocalRtRefs,
    core_refs: &HashMap<&str, FuncRef>,
    meta: &ProgramMeta<'_>,
    map: Value,
    key: Value,
    val: Value,
    value_ty: &Ty,
    ptr_ty: Type,
) -> Result<(), String> {
    let plan = meta
        .plan_release(value_ty)
        .map_err(|error| format!("unsupported Map value {error}"))?;
    let layout = &plan.root().layout;
    let val = jit_values::coerce_arg(builder, val, value_ty);
    let (value_ptr, canary) = create_map_value_staging_slot(builder, layout, ptr_ty);
    store_layout_value(builder, val, value_ptr, 0, value_ty);
    if canary {
        emit_verify_map_slot_canary(builder, rt, value_ptr, layout.size, None);
    }
    let call = builder.ins().call(
        core_refs["avocet_map_insert_owned_v1"],
        &[map, key, value_ptr],
    );
    let status = builder.inst_results(call)[0];
    let succeeded = builder.ins().icmp_imm(IntCC::Equal, status, 0);
    let inserted = builder.create_block();
    let failed = builder.create_block();
    builder.ins().brif(succeeded, inserted, &[], failed, &[]);
    builder.switch_to_block(failed);
    let trap_id = builder.ins().iconst(
        types::I64,
        avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
    );
    builder.ins().call(rt.trap, &[trap_id]);
    builder.ins().jump(inserted, &[]);
    builder.switch_to_block(inserted);
    if canary {
        emit_verify_map_slot_canary(builder, rt, value_ptr, layout.size, None);
    }
    Ok(())
}

/// Emits one CFG body (a function or an inline `test`) with native ownership lowering.
#[allow(clippy::too_many_arguments)]
fn compile_native_cfg_body<M: Module>(
    module: &mut M,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    func_id: FuncId,
    cfg: &MirCfgBody,
    source_body: Option<&MirBlock>,
    meta: &ProgramMeta<'_>,
    rt_funcs: &RtFuncs,
    traps: &mut TrapTable,
    mut string_src: StringSource<'_>,
    map_descriptors: &mut MapDescriptorCache,
    ptr_ty: Type,
    polling: bool,
) -> Result<(), String> {
    // Ordered maps: their function references are declared in key order, so the function's
    // CLIF does not depend on hash order (DESIGN-CG-007).
    let mut spawn_adapters = std::collections::BTreeMap::new();
    let mut closure_adapters = std::collections::BTreeMap::new();
    for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
        if let MirInst::Assign {
            place,
            rvalue: MirRvalue::Call { callee, args },
            ..
        } = inst
            && let Some(target) = jit_values::closure_target(callee)
            && !closure_adapters.contains_key(callee)
        {
            let (id, _) = meta
                .cfg_callees
                .get(target)
                .ok_or("missing native closure body")?;
            let ty = jit_ownership::cfg_place_ty(cfg, meta, place).ok_or("closure has no type")?;
            let captures = args
                .iter()
                .map(|arg| {
                    let MirOperand::Place(place) = &arg.operand else {
                        return None;
                    };
                    jit_ownership::cfg_place_ty(cfg, meta, place)
                })
                .collect::<Option<Vec<_>>>()
                .ok_or("closure capture has no type")?;
            let env = map_descriptors
                .get_or_define_closure_env(module, rt_funcs, meta, &captures, ptr_ty)?;
            let adapter = jit_values::compile_adapter(
                module,
                rt_funcs,
                *id,
                &ty,
                &captures,
                env.as_ref().map(|(_, layout)| layout),
                meta.fn_ids
                    .iter()
                    .position(|candidate| *candidate == Some(*id))
                    .and_then(|index| meta.owned_params.get(index))
                    .map_or(&[], Vec::as_slice),
            )?;
            closure_adapters.insert(callee.clone(), (adapter, env));
        }
        let (MirInst::Assign {
            rvalue: MirRvalue::Call { callee, args },
            ..
        }
        | MirInst::Eval {
            rvalue: MirRvalue::Call { callee, args },
            ..
        }) = inst
        else {
            continue;
        };
        let Some(("spawn" | "timeout", target)) = jit_task::closure_call(callee) else {
            continue;
        };
        if !spawn_adapters.contains_key(callee) {
            let captures = args
                .iter()
                .skip(1)
                .map(|arg| {
                    match &arg.operand {
                        MirOperand::Place(place) => jit_ownership::cfg_place_ty(cfg, meta, place),
                        _ => None,
                    }
                    .ok_or("spawn capture has no typed slot")
                })
                .collect::<Result<Vec<_>, _>>()?;
            let (target_id, result_ty) = meta
                .cfg_callees
                .get(target)
                .ok_or("missing native spawn body")?;
            let adapters = jit_task::compile_adapters(
                module,
                *target_id,
                result_ty,
                &captures,
                meta,
                rt_funcs,
                traps,
                string_src.reborrow(),
                map_descriptors,
                ptr_ty,
            )?;
            spawn_adapters.insert(callee.clone(), adapters);
        }
    }
    let ret_val_ty = clif_val_ty(&cfg.return_type);
    // A poll function returns its status; the result goes into the frame.
    let ret_clif_ty = if polling { types::I64 } else { ret_val_ty };
    let frame_layout = AsyncFrameLayout::new(cfg);
    // A failed `assert` names its test, like the tree translator's assertion traps. The trap
    // operands are registered up front, keyed by instruction address, because calls borrow
    // the trap table while the body is emitted.
    let assert_owner = cfg
        .name
        .strip_prefix("test \"")
        .and_then(|name| name.strip_suffix('"'))
        .unwrap_or("<function>");
    let is_aot_src = matches!(string_src, StringSource::Aot(_));
    let bounds_id = (!is_aot_src).then(|| traps.register_list_bounds());
    let mut assert_traps: HashMap<*const MirInst, i64> = HashMap::new();
    // Sized integer arithmetic and conversions: the trap operand and the type's range.
    let mut narrow_checks: HashMap<*const MirInst, (i64, i64, i64)> = HashMap::new();
    let mut division_checks = HashMap::new();
    let mut arithmetic_checks = HashMap::new();
    let mut shift_checks = HashMap::new();
    let mut clamp_checks = HashMap::new();
    // A violated `invariant` names the struct literal that built the value, like the tree
    // translator's `construct` traps.
    let mut invariant_checks: HashMap<
        *const MirInst,
        (i64, &HirStruct, &avocet_hir::HirInvariant),
    > = HashMap::new();
    let mut struct_sites: HashMap<String, ByteSpan> = HashMap::new();
    for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
        let arithmetic = match inst {
            MirInst::Assign {
                place,
                span,
                rvalue:
                    MirRvalue::Binary {
                        op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div,
                        ..
                    }
                    | MirRvalue::Unary {
                        op: UnaryOp::Neg, ..
                    },
            }
            | MirInst::CompoundAssign { place, span, .. } => {
                jit_ownership::cfg_place_ty(cfg, meta, place)
                    .filter(Ty::is_int)
                    .map(|ty| (ty, *span))
            }
            _ => None,
        };
        if let Some((ty, span)) = arithmetic {
            let id = traps.register_integer_overflow(span, ty.to_string());
            arithmetic_checks.insert(
                inst as *const MirInst,
                if is_aot_src {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                },
            );
        }
        if let MirInst::Assign {
            rvalue:
                MirRvalue::Binary {
                    op: BinaryOp::Div | BinaryOp::Mod,
                    ..
                },
            span,
            ..
        }
        | MirInst::CompoundAssign {
            op: AssignOp::DivAssign | AssignOp::ModAssign,
            span,
            ..
        } = inst
        {
            let id = traps.register_division_by_zero(*span);
            division_checks.insert(
                inst as *const MirInst,
                if is_aot_src {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                },
            );
        }
        if let MirInst::Assign {
            rvalue: MirRvalue::Shift {
                left_ty, right_ty, ..
            },
            span,
            ..
        } = inst
        {
            let width = integer_bit_width(left_ty);
            let id = traps.register_invalid_shift_count(
                *span,
                left_ty.to_string(),
                right_ty.to_string(),
                width,
            );
            shift_checks.insert(
                inst as *const MirInst,
                if is_aot_src {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                },
            );
        }
        if let MirInst::CompoundAssign {
            op: AssignOp::ShlAssign | AssignOp::ShrAssign,
            place_ty,
            operand_ty,
            span,
            ..
        } = inst
        {
            let id = traps.register_invalid_shift_count(
                *span,
                place_ty.to_string(),
                operand_ty.to_string(),
                integer_bit_width(place_ty),
            );
            shift_checks.insert(
                inst as *const MirInst,
                if is_aot_src {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                },
            );
        }
        if let MirInst::Assign {
            rvalue: MirRvalue::Call { callee, .. },
            span,
            ..
        }
        | MirInst::Eval {
            rvalue: MirRvalue::Call { callee, .. },
            span,
        } = inst
            && let Some(ty) = callee
                .strip_prefix("$numeric_clamp:")
                .and_then(Ty::from_primitive_name)
        {
            let id = traps.register_invalid_clamp_bounds(*span, ty.to_string());
            clamp_checks.insert(
                inst as *const MirInst,
                if is_aot_src {
                    traps.aot_operand(id)
                } else {
                    i64::from(id)
                },
            );
        }
        if let MirInst::Assign {
            place,
            rvalue: MirRvalue::StructInit { .. } | MirRvalue::StackStructInit { .. },
            span,
        } = inst
        {
            struct_sites.insert(place.to_string(), *span);
        }
        if let MirInst::ContractCheck {
            kind:
                avocet_mir::ContractCheckKind::Invariant {
                    struct_name,
                    phase:
                        phase @ (avocet_mir::InvariantPhase::Construct
                        | avocet_mir::InvariantPhase::FieldAssign),
                },
            target: Some(target),
            site,
            span,
            ..
        } = inst
        {
            let def = meta
                .struct_by_name
                .get(struct_name)
                .and_then(|&idx| meta.structs.get(idx))
                .ok_or_else(|| format!("unknown struct '{struct_name}' in invariant"))?;
            let inv = def
                .invariants
                .iter()
                .find(|inv| inv.span == *span)
                .ok_or_else(|| format!("unknown invariant of '{struct_name}'"))?;
            // A field assignment names its target, as the tree translator's `field_assign` traps.
            let (site, phase) = if *phase == avocet_mir::InvariantPhase::FieldAssign {
                (site.unwrap_or(*span), "field_assign")
            } else {
                (
                    site.or_else(|| struct_sites.get(target).copied())
                        .unwrap_or(*span),
                    "construct",
                )
            };
            let trap_id = traps.register_invariant(
                def.name.clone(),
                inv.raw_text.clone(),
                inv.span,
                site,
                phase.to_string(),
            );
            let operand = if is_aot_src {
                traps.aot_operand(trap_id)
            } else {
                i64::from(trap_id)
            };
            invariant_checks.insert(inst as *const MirInst, (operand, def, inv));
        }
        if let MirInst::ContractCheck {
            kind: avocet_mir::ContractCheckKind::Assert,
            message,
            span,
            ..
        } = inst
        {
            let trap_id =
                traps.register_assertion(assert_owner.to_string(), *span, message.clone());
            let operand = if is_aot_src {
                traps.aot_operand(trap_id)
            } else {
                i64::from(trap_id)
            };
            assert_traps.insert(inst as *const MirInst, operand);
        }
        if let MirInst::ContractCheck {
            kind: avocet_mir::ContractCheckKind::Requires,
            condition,
            target: Some(callee),
            span,
            ..
        } = inst
        {
            let trap_id =
                traps.register_builtin_precondition(callee.clone(), condition.clone(), *span);
            let operand = if is_aot_src {
                traps.aot_operand(trap_id)
            } else {
                i64::from(trap_id)
            };
            assert_traps.insert(inst as *const MirInst, operand);
        }
        // Any checked integer conversion (`u8(n)`, `u64(x)`, `i64(u)`, also inserted after
        // narrow arithmetic by `check_narrow_results`) and compound assignment to a narrow
        // struct field raise `E3021` for a value outside the type's range.
        let checked: Option<(Ty, ByteSpan)> = match inst {
            MirInst::Assign {
                rvalue: MirRvalue::NumericConvert { target, .. },
                span,
                ..
            }
            | MirInst::Eval {
                rvalue: MirRvalue::NumericConvert { target, .. },
                span,
            } => target.is_int().then(|| (target.clone(), *span)),
            MirInst::CompoundAssign { place, span, .. } => {
                jit_ownership::cfg_place_ty(cfg, meta, place)
                    .filter(|ty| ty.narrow_int_range().is_some())
                    .map(|ty| (ty, *span))
            }
            _ => None,
        };
        if let Some((ty, span)) = checked {
            let trap_id = traps.register_integer_overflow(span, ty.to_string());
            let operand = if is_aot_src {
                traps.aot_operand(trap_id)
            } else {
                i64::from(trap_id)
            };
            let (min, max) = ty.narrow_int_range().unwrap_or((0, 0));
            narrow_checks.insert(inst as *const MirInst, (operand, min, max));
        }
    }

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
    ctx.func.signature.returns.push(AbiParam::new(ret_clif_ty));

    let rt = rt_funcs.import_into(module, &mut ctx.func);
    let par_lambdas_by_span = source_body
        .map(jit_par::collect_par_lambdas)
        .unwrap_or_default();
    let mut par_lambda_temps: HashMap<usize, (&[avocet_hir::HirLambdaParam], &MirExpr)> =
        HashMap::new();
    // Fused `std.par.reduce(std.par.zip_map(a, b, |x, y| x * y), init, |acc, v| acc + v)` on `[f64]`:
    // skip materializing the intermediate product list when its sole non-drop use is the sum reduce.
    // The reduce reads the inputs of the `zip_map`, so nothing in between may change them, suspend
    // or leave the function. The drops in between wait until the reduce has read the inputs.
    let fused_dot_temps: HashSet<usize> = {
        let mut lam_by_temp: HashMap<usize, ByteSpan> = HashMap::new();
        let mut mul_zips: HashSet<usize> = HashSet::new();
        for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
            if let MirInst::Assign {
                place: MirPlace::Temp(tid),
                rvalue: MirRvalue::Lambda { .. },
                span,
            } = inst
            {
                lam_by_temp.insert(tid.0, *span);
            }
        }
        for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
            if let MirInst::Assign {
                place: MirPlace::Temp(tid),
                rvalue: MirRvalue::Call { callee, args },
                ..
            } = inst
                && callee == "std.par.zip_map"
                && args.len() == 3
                && matches!(cfg.temps.get(tid.0).map(|t| &t.ty), Some(Ty::List(e)) if **e == Ty::F64)
                && let MirOperand::Place(MirPlace::Temp(lam_tid)) = &args[2].operand
                && let Some(span) = lam_by_temp.get(&lam_tid.0)
                && let Some(&(params, body)) = par_lambdas_by_span.get(span)
                && params.len() == 2
                && match_zip_binop_expr(body, params[0].local_id, params[1].local_id) == Some(2)
            {
                mul_zips.insert(tid.0);
            }
        }
        let mut use_counts: HashMap<usize, usize> = HashMap::new();
        let mut reduce_candidates: HashSet<usize> = HashSet::new();
        for bb in &cfg.blocks {
            for (index, inst) in bb.insts.iter().enumerate() {
                if let MirInst::Assign {
                    place,
                    rvalue: MirRvalue::Call { callee, args },
                    ..
                } = inst
                    && callee == "std.par.reduce"
                    && args.len() == 3
                    && jit_ownership::cfg_place_ty(cfg, meta, place) == Some(Ty::F64)
                    && let MirOperand::Place(MirPlace::Temp(z_tid)) = &args[0].operand
                    && mul_zips.contains(&z_tid.0)
                    && bb.insts[..index]
                        .iter()
                        .rev()
                        .take_while(|inst| !assigns_temp(inst, z_tid.0))
                        .all(can_run_inside_fused_dot)
                    && bb.insts[..index]
                        .iter()
                        .any(|inst| assigns_temp(inst, z_tid.0))
                    && let MirOperand::Place(MirPlace::Temp(lam_tid)) = &args[2].operand
                    && let Some(span) = lam_by_temp.get(&lam_tid.0)
                    && let Some(&(params, body)) = par_lambdas_by_span.get(span)
                    && params.len() == 2
                    && match_reduce_add_expr(body, params[0].local_id, params[1].local_id)
                {
                    reduce_candidates.insert(z_tid.0);
                }
                if !matches!(inst, MirInst::Drop { .. }) {
                    let mut count_op = |op: &MirOperand| {
                        if let MirOperand::Place(MirPlace::Temp(id)) = op
                            && mul_zips.contains(&id.0)
                        {
                            *use_counts.entry(id.0).or_insert(0) += 1;
                        }
                    };
                    if let MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } = inst {
                        match rvalue {
                            MirRvalue::Use(op)
                            | MirRvalue::Unary { operand: op, .. }
                            | MirRvalue::NumericConvert { operand: op, .. }
                            | MirRvalue::UnwrapTry(op)
                            | MirRvalue::PropagateTry(op) => count_op(op),
                            MirRvalue::Binary { left, right, .. }
                            | MirRvalue::StrAppendOwned { left, right } => {
                                count_op(left);
                                count_op(right);
                            }
                            MirRvalue::Call { args, .. } => {
                                args.iter().for_each(|a| count_op(&a.operand));
                            }
                            MirRvalue::ListInit(ops)
                            | MirRvalue::StackListInit(ops)
                            | MirRvalue::TupleInit(ops) => ops.iter().for_each(&mut count_op),
                            MirRvalue::StructInit { fields, .. }
                            | MirRvalue::StackStructInit { fields, .. }
                            | MirRvalue::AllocAt { fields, .. } => {
                                fields.iter().for_each(|(_, op)| count_op(op));
                            }
                            _ => {}
                        }
                    }
                }
            }
            if let MirTerminator::Return {
                value: Some(MirOperand::Place(MirPlace::Temp(id))),
            } = &bb.terminator
                && mul_zips.contains(&id.0)
            {
                *use_counts.entry(id.0).or_insert(0) += 1;
            }
        }
        reduce_candidates
            .into_iter()
            .filter(|id| use_counts.get(id).copied() == Some(1))
            .collect()
    };
    // The inputs of the `zip_map` being fused, and the drops that wait for its reduce.
    let mut fused_dot_inputs: Option<(Value, Value)> = None;
    let mut fused_dot_drops: Vec<(Value, Ty)> = Vec::new();
    let is_aot = matches!(string_src, StringSource::Aot(_));
    let mut local_strings = string_src.bind_in_func(module, &mut ctx.func);
    // Heap fields and list elements overwritten in place, plus heap fields released when
    // `DropReuse` reuses a record, are dropped through `emit_value_drop` even when no local
    // or temp of their type appears in the body (e.g. `b.status = none`).
    let displaced_drop_types: Vec<Ty> = cfg
        .blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .flat_map(|inst| match inst {
            MirInst::Assign {
                place: place @ (MirPlace::Field { .. } | MirPlace::Index { .. }),
                ..
            } => jit_ownership::cfg_place_ty(cfg, meta, place)
                .filter(avocet_mir::needs_rc)
                .into_iter()
                .collect::<Vec<_>>(),
            MirInst::Assign {
                rvalue: MirRvalue::DropReuse { type_name, .. },
                ..
            } => meta
                .struct_by_name
                .get(type_name.as_str())
                .into_iter()
                .flat_map(|&id| &meta.structs[id].fields)
                .filter(|f| avocet_mir::needs_rc(&f.ty))
                .map(|f| f.ty.clone())
                .collect(),
            _ => Vec::new(),
        })
        .chain(
            cfg.params
                .iter()
                .filter(|p| p.is_mut && avocet_mir::needs_rc(&p.ty))
                .map(|p| p.ty.clone()),
        )
        .collect();
    // Collect every concrete managed type that `emit_value_drop` may release in deterministic
    // sorted order (DESIGN-CG-007) and compile its `ReleasePlan` function once per module.
    let mut candidate_drops: std::collections::BTreeMap<String, Ty> =
        std::collections::BTreeMap::new();
    let mut register_drop_ty = |ty: &Ty| {
        if avocet_mir::needs_rc(ty) {
            candidate_drops
                .entry(ty.to_string())
                .or_insert_with(|| ty.clone());
        }
    };
    for ty in cfg
        .blocks
        .iter()
        .flat_map(|bb| &bb.insts)
        .filter_map(|inst| match inst {
            MirInst::Drop { ty, .. } | MirInst::MakeUnique { ty, .. } => Some(ty),
            _ => None,
        })
        .chain(displaced_drop_types.iter())
        .chain(cfg.locals.iter().map(|l| &l.ty))
        .chain(cfg.temps.iter().map(|t| &t.ty))
        .chain(cfg.params.iter().map(|p| &p.ty))
        .chain(std::iter::once(&cfg.return_type))
    {
        register_drop_ty(ty);
    }
    // Expand transitive child types from each root `ReleasePlan` (field reads, list/map
    // indexing, `MakeUnique`, `DropReuse`) so `emit_value_drop` never misses a reachable type.
    let roots: Vec<Ty> = candidate_drops.values().cloned().collect();
    for root_ty in roots {
        if let Ok(plan) = meta.plan_release(&root_ty) {
            for node in &plan.nodes {
                if avocet_mir::needs_rc(&node.ty) {
                    candidate_drops
                        .entry(node.ty.to_string())
                        .or_insert_with(|| node.ty.clone());
                }
            }
        }
    }
    let mut planned_drops: HashMap<String, FuncRef> = HashMap::new();
    for (key, ty) in candidate_drops {
        let plan = meta
            .plan_release(&ty)
            .map_err(|e| format!("unsupported release for '{ty}': {e}"))?;
        let is_inline_fast_path = match &plan.root().release {
            avocet_mir::ReleaseClass::Trivial | avocet_mir::ReleaseClass::Runtime(_) => true,
            avocet_mir::ReleaseClass::List(child) => match &plan.nodes[*child].release {
                avocet_mir::ReleaseClass::Trivial
                | avocet_mir::ReleaseClass::Runtime(
                    avocet_mir::RuntimeRelease::String | avocet_mir::RuntimeRelease::Closure,
                ) => true,
                avocet_mir::ReleaseClass::List(inner) => matches!(
                    plan.nodes[*inner].release,
                    avocet_mir::ReleaseClass::Trivial
                        | avocet_mir::ReleaseClass::Runtime(avocet_mir::RuntimeRelease::String)
                ),
                _ => false,
            },
            _ => false,
        };
        if !is_inline_fast_path {
            let release_id =
                map_descriptors.get_or_define_release(module, rt_funcs, meta, &ty, ptr_ty)?;
            planned_drops.insert(key, module.declare_func_in_func(release_id, &mut ctx.func));
        }
    }
    let mut callee_refs: HashMap<String, FuncRef> = HashMap::new();
    let mut core_refs: HashMap<&'static str, FuncRef> = HashMap::new();
    let mut c_refs: HashMap<String, jit_ffi::ForeignRef> = HashMap::new();
    let closure_refs: HashMap<_, _> = closure_adapters
        .into_iter()
        .map(|(name, (id, env))| {
            let adapter = module.declare_func_in_func(id, &mut ctx.func);
            let env = env
                .map(|(data, layout)| (module.declare_data_in_func(data, &mut ctx.func), layout));
            (name, (adapter, env))
        })
        .collect();
    let spawn_refs: HashMap<_, _> = spawn_adapters
        .into_iter()
        .map(|(name, (poll, cleanup))| {
            (
                name,
                (
                    module.declare_func_in_func(poll, &mut ctx.func),
                    module.declare_func_in_func(cleanup, &mut ctx.func),
                ),
            )
        })
        .collect();
    for symbol in [
        "avocet_py_object_drop",
        "avocet_py_error_drop",
        "avocet_map_len",
        "avocet_map_new_v1",
        "avocet_map_insert_owned_v1",
        "avocet_map_get_owned_v1",
        "avocet_map_iter_begin_v1",
        "avocet_map_iter_end_v1",
        "avocet_map_iter_next_v1",
        "avocet_map_lookup_borrowed_v1",
        "avocet_map_copy_v1",
        "avocet_map_cow_owned_v1",
        "avocet_map_drop_v1",
        "avocet_arena_new_v1",
        "avocet_arena_drop",
        "avocet_optional_str_drop",
        "avocet_json_encode",
        "avocet_json_decode",
        "avocet_http_get_json",
        "avocet_net_drop",
        "avocet_db_drop",
        "avocet_tensor_drop",
        "avocet_list_drop_optional_str_lists",
        "avocet_list_drop_str_pairs",
        "avocet_list_drop_sized",
        "avocet_list_drop_closures",
        "avocet_list_insert_bytes",
        "avocet_list_remove_bytes",
        "avocet_closure_new_v1",
        "avocet_closure_entry",
        "avocet_closure_drop",
        "avocet_callback_new",
        "avocet_callback_poll",
        "avocet_callback_release",
        "avocet_task_scope_enter",
        "avocet_task_scope_close",
        "avocet_task_scope_cancel",
        "avocet_task_spawn_words",
        "avocet_task_await_words",
        "avocet_task_timeout_words",
        "avocet_task_timeout_message",
        "avocet_task_restore_trap",
        "avocet_promote_list",
    ] {
        let index = avocet_rt::core_fn_index(symbol).unwrap();
        core_refs.insert(
            symbol,
            module.declare_func_in_func(rt_funcs.core[index], &mut ctx.func),
        );
    }
    let cow = jit_cow::CowRefs::from_core(|symbol| {
        let idx = avocet_rt::core_fn_index(symbol)?;
        Some(module.declare_func_in_func(rt_funcs.core[idx], &mut ctx.func))
    })?;
    if polling {
        // An exit without a value reports whether the task was cancelled, also in a body that
        // has no `await` and so no cancellation checkpoint.
        let symbol = "avocet_task_current_cancelled";
        let idx = avocet_rt::core_fn_index(symbol)
            .ok_or_else(|| format!("runtime symbol '{symbol}' is not in CORE_FNS"))?;
        core_refs.insert(
            symbol,
            module.declare_func_in_func(rt_funcs.core[idx], &mut ctx.func),
        );
    }
    for inst in cfg.blocks.iter().flat_map(|bb| &bb.insts) {
        let (MirInst::Assign {
            rvalue: MirRvalue::Call { callee, args },
            ..
        }
        | MirInst::Eval {
            rvalue: MirRvalue::Call { callee, args },
            ..
        }) = inst
        else {
            continue;
        };
        let (normalized, _) = jit_ownership::native_call_parts(cfg, meta, callee, args);
        if let Some((namespace, name)) = avocet_ffi::split_foreign_callee(callee)
            && let Some(foreign) = meta
                .foreign_fns
                .get(&(namespace.to_string(), name.to_string()))
        {
            let one = HashMap::from([((namespace.to_string(), name.to_string()), foreign.clone())]);
            let refs = jit_ffi::foreign_refs(module, &mut ctx.func, &one);
            c_refs.insert(
                callee.clone(),
                refs.into_values().next().expect("one import"),
            );
            continue;
        }
        if let Some(("scope", target)) = jit_task::closure_call(callee) {
            let &(id, _) = meta
                .cfg_callees
                .get(target)
                .ok_or("missing native scope body")?;
            callee_refs.insert(
                target.to_string(),
                module.declare_func_in_func(id, &mut ctx.func),
            );
            continue;
        }
        let symbols: Vec<&'static str> = if normalized == "task.is_cancelled" {
            vec!["avocet_task_current_cancelled"]
        } else if let Some(method) = normalized.strip_prefix('.') {
            jit_ownership::CORE_RECEIVERS
                .iter()
                .filter_map(|recv| jit_ownership::native_method(recv, method))
                .flat_map(|(kind, ..)| kind.symbol().into_iter().chain(kind.word_symbol()))
                .collect()
        } else {
            jit_ownership::native_sys_call(&normalized)
                .and_then(|op| op.symbol())
                .into_iter()
                .collect()
        };
        if normalized.starts_with('.') || !symbols.is_empty() {
            for symbol in symbols {
                if !core_refs.contains_key(symbol) {
                    let idx = avocet_rt::core_fn_index(symbol)
                        .ok_or_else(|| format!("runtime symbol '{symbol}' is not in CORE_FNS"))?;
                    let id = rt_funcs.core[idx];
                    core_refs.insert(symbol, module.declare_func_in_func(id, &mut ctx.func));
                }
            }
        } else if let Some(&(id, _)) = meta.cfg_callees.get(&normalized)
            && !callee_refs.contains_key(&normalized)
        {
            let func_ref = module.declare_func_in_func(id, &mut ctx.func);
            callee_refs.insert(normalized, func_ref);
        }
    }

    for name in avocet_mir::value_eq_glue::map_equality_callees(cfg) {
        if let Some(&(id, _)) = meta.cfg_callees.get(&name)
            && !callee_refs.contains_key(&name)
        {
            let func_ref = module.declare_func_in_func(id, &mut ctx.func);
            callee_refs.insert(name, func_ref);
        }
    }

    {
        let mut builder = FunctionBuilder::new(&mut ctx.func, builder_ctx);
        let blocks: Vec<Block> = (0..cfg.blocks.len())
            .map(|_| builder.create_block())
            .collect();
        let entry = if polling {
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
        builder.declare_var(ret_var, ret_val_ty);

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
        let read_local = |builder: &mut FunctionBuilder<'_>,
                          id: usize,
                          local_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Value {
            let (v, ct, _) = local_vars[&id];
            if let Some(&slot) = addr_of_slots.get(&id) {
                let value = builder.ins().stack_load(ct, slot, 0);
                if let Some(ty) = addr_of_narrow.get(&id) {
                    let narrow = match ty {
                        Ty::I8 | Ty::U8 => types::I8,
                        Ty::I16 | Ty::U16 => types::I16,
                        Ty::I32 | Ty::U32 => types::I32,
                        _ => unreachable!(),
                    };
                    let value = builder.ins().ireduce(narrow, value);
                    if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32) {
                        builder.ins().sextend(types::I64, value)
                    } else {
                        builder.ins().uextend(types::I64, value)
                    }
                } else {
                    value
                }
            } else {
                builder.use_var(v)
            }
        };
        let write_local =
            |builder: &mut FunctionBuilder<'_>,
             id: usize,
             val: Value,
             local_vars: &HashMap<usize, (Variable, Type, Ty)>| {
                if let Some(&slot) = addr_of_slots.get(&id) {
                    builder.ins().stack_store(val, slot, 0);
                } else {
                    builder.def_var(local_vars[&id].0, val);
                }
            };

        // Bind incoming parameters in bb0. A `mut` parameter arrives as the address of the
        // caller's slot: the body works on a copy that every `return` writes back.
        builder.switch_to_block(entry);
        let entry_params: Vec<Value> = builder.block_params(entry).to_vec();
        let frame = polling.then(|| entry_params[0]);
        let mut resume_sites = HashMap::new();
        let frame_vars: Vec<(Variable, Type, i32)> = cfg
            .locals
            .iter()
            .map(|l| &local_vars[&l.id.0])
            .chain(cfg.temps.iter().map(|t| &temp_vars[&t.id.0]))
            .zip(&frame_layout.vars)
            .map(|(&(var, ty, _), &offset)| (var, ty, offset))
            .collect();
        let reload_frame = |builder: &mut FunctionBuilder<'_>, frame| {
            for &(var, ty, offset) in &frame_vars {
                let value = builder.ins().load(ty, MemFlags::new(), frame, offset);
                builder.def_var(var, value);
            }
        };
        // `(local, base, offset)`: where a `return` stores the value of a `mut` parameter.
        let mut mut_params: Vec<(usize, Value, i32)> = Vec::new();
        let mut mut_heap_param_ids: HashSet<usize> = HashSet::new();
        if let Some(frame) = frame {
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
                resume_sites.insert(inst as *const MirInst, (state as i64, resume));
            }
            dispatch.emit(&mut builder, state, blocks[0]);
            builder.switch_to_block(blocks[0]);
            reload_frame(&mut builder, frame);
            let zero = zero_value(&mut builder, ret_val_ty);
            builder.def_var(ret_var, zero);
            for p in cfg.params.iter().filter(|p| p.is_mut) {
                let offset = frame_layout
                    .local(cfg, p.local)
                    .ok_or("missing async parameter slot")?;
                mut_params.push((p.local.0, frame, offset));
                if avocet_mir::needs_rc(&p.ty) {
                    mut_heap_param_ids.insert(p.local.0);
                }
            }
        }
        for (idx, p) in cfg.params.iter().enumerate().filter(|_| !polling) {
            if let Some(&(_, ct, _)) = local_vars.get(&p.local.0) {
                if p.is_mut {
                    let value = builder
                        .ins()
                        .load(ct, MemFlags::new(), entry_params[idx], 0);
                    write_local(&mut builder, p.local.0, value, &local_vars);
                    mut_params.push((p.local.0, entry_params[idx], 0));
                    if avocet_mir::needs_rc(&p.ty) {
                        mut_heap_param_ids.insert(p.local.0);
                    }
                } else {
                    write_local(&mut builder, p.local.0, entry_params[idx], &local_vars);
                }
            }
        }
        let write_back = |builder: &mut FunctionBuilder<'_>| {
            for &(id, ptr, offset) in &mut_params {
                let value = read_local(builder, id, &local_vars);
                builder.ins().store(MemFlags::new(), value, ptr, offset);
            }
        };

        // `list[index]` of a list value already loaded, such as the field in `r.items[0]`.
        let index_list = |builder: &mut FunctionBuilder<'_>,
                          list: Value,
                          ty: &Ty,
                          index: &MirOperand,
                          site: (u32, u32),
                          strings: &mut LocalStringSource<'_>,
                          local_vars: &HashMap<usize, (Variable, Type, Ty)>,
                          temp_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Result<(Value, Ty), String> {
            if let Ty::Map { value, .. } = ty {
                let index = match index {
                    MirOperand::ConstInt(raw) => {
                        builder.ins().iconst(types::I64, parse_int_literal(raw)?)
                    }
                    MirOperand::ConstStr(s) => strings.emit_static_string(builder, ptr_ty, s)?,
                    MirOperand::ConstBool(value) => {
                        builder.ins().iconst(types::I64, i64::from(*value))
                    }
                    MirOperand::Place(MirPlace::Local { id, .. }) => {
                        read_local(builder, id.0, local_vars)
                    }
                    MirOperand::Place(MirPlace::Temp(id)) => builder.use_var(temp_vars[&id.0].0),
                    other => return Err(format!("unsupported CFG map index {other}")),
                };
                let result = emit_map_read(
                    builder,
                    &rt,
                    &core_refs,
                    meta,
                    list,
                    index,
                    value,
                    MapReadMode::Index {
                        missing_trap: avocet_rt::aot::AotTrapKind::MapKeyNotFound.with_id(0),
                        ret_clif_ty,
                    },
                    ptr_ty,
                )?;
                return Ok((result, value.as_ref().clone()));
            }
            let Ty::List(elem) = ty else {
                return Err("unsupported CFG list index".to_string());
            };
            let index = match index {
                MirOperand::ConstInt(raw) => {
                    builder.ins().iconst(types::I64, parse_int_literal(raw)?)
                }
                MirOperand::Place(MirPlace::Local { id, .. }) => {
                    read_local(builder, id.0, local_vars)
                }
                MirOperand::Place(MirPlace::Temp(id)) => builder.use_var(temp_vars[&id.0].0),
                other => return Err(format!("unsupported CFG list index {other}")),
            };
            // The header and buffer are read inline, as `avocet_list_len` and
            // `avocet_list_get[_bytes]` would: a null list has no elements, and the
            // unsigned comparison rejects negative i64 indices as well.
            let pass = builder.create_block();
            let present = builder.create_block();
            let fail = builder.create_block();
            builder.append_block_param(fail, types::I64);
            builder.set_cold_block(fail);
            let no_elements = builder.ins().iconst(types::I64, 0);
            builder.ins().brif(list, present, &[], fail, &[no_elements]);
            builder.switch_to_block(present);
            let len = builder.ins().load(
                types::I64,
                MemFlags::trusted(),
                list,
                avocet_rt::AVOCET_LIST_LEN_OFFSET as i32,
            );
            let valid = builder.ins().icmp(IntCC::UnsignedLessThan, index, len);
            builder.ins().brif(valid, pass, &[], fail, &[len]);
            builder.switch_to_block(fail);
            let len = builder.block_params(fail)[0];
            let line = builder.ins().iconst(types::I32, i64::from(site.0));
            let col = builder.ins().iconst(types::I32, i64::from(site.1));
            builder.ins().call(rt.list_bounds, &[index, len, line, col]);
            if let Some(id) = bounds_id {
                let id = builder.ins().iconst(types::I64, i64::from(id));
                builder.ins().call(rt.trap, &[id]);
            }
            let zero = zero_value(builder, ret_clif_ty);
            builder.ins().return_(&[zero]);
            builder.switch_to_block(pass);
            let stride = list_element_stride(elem, meta.structs);
            let data = builder.ins().load(
                ptr_ty,
                MemFlags::trusted(),
                list,
                avocet_rt::AVOCET_LIST_DATA_OFFSET as i32,
            );
            let addr = list_elem_addr(builder, data, index, stride);
            let value = if stride > 8 {
                builder
                    .ins()
                    .load(clif_val_ty(elem), MemFlags::new(), addr, 0)
            } else {
                let bits = load_elem_word(builder, addr, stride);
                word_to_value(builder, bits, elem)
            };
            Ok((value, elem.as_ref().clone()))
        };

        // Resolve the receiver before checking the index.
        // Releases one reference to `val`, a heap value of type `ty`, using the shared
        // `ReleasePlan` (fast inline paths for `str`, runtime handles, and scalar/string lists;
        // module-cached `ReleasePlan` release functions for all boxes and nested/generic lists).
        let emit_value_drop = |builder: &mut FunctionBuilder<'_>, val: Value, ty: &Ty| {
            if !avocet_mir::needs_rc(ty) {
                return;
            }
            if let Some(&drop_fn) = planned_drops.get(&ty.to_string()) {
                builder.ins().call(drop_fn, &[val]);
                return;
            }
            if let Some(symbol) = jit_values::drop_symbol(meta, ty) {
                builder.ins().call(core_refs[symbol], &[val]);
                return;
            }
            if *ty == Ty::Str {
                builder.ins().call(rt.str_drop, &[val]);
                return;
            }
            if let Ty::List(elem) = ty {
                if **elem == Ty::Str {
                    builder.ins().call(rt.list_drop_str, &[val]);
                    return;
                }
                if !avocet_mir::needs_rc(elem) {
                    builder.ins().call(rt.list_drop, &[val]);
                    return;
                }
                if let Ty::List(inner) = elem.as_ref()
                    && (**inner == Ty::Str || !avocet_mir::needs_rc(inner))
                {
                    let strings = builder
                        .ins()
                        .iconst(types::I8, i64::from(**inner == Ty::Str));
                    builder.ins().call(rt.list_drop_lists, &[val, strings]);
                    return;
                }
            }
            unreachable!("missing ReleasePlan drop function for managed type '{ty}'");
        };

        let eval_index = |builder: &mut FunctionBuilder<'_>,
                          base: &MirPlace,
                          index: &MirOperand,
                          site: (u32, u32),
                          strings: &mut LocalStringSource<'_>,
                          local_vars: &HashMap<usize, (Variable, Type, Ty)>,
                          temp_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Result<(Value, Ty), String> {
            // `p.pts[i]`, `cubes[i][j][k]`, `maps[i]["a"]`: replay field and index steps
            // from the root binding before evaluating the final index.
            enum IndexStep<'s> {
                Field(&'s str),
                Index(&'s MirOperand, (u32, u32)),
            }
            let mut steps = Vec::new();
            let mut root = base;
            loop {
                match root {
                    MirPlace::Field { base, field } => {
                        steps.push(IndexStep::Field(field.as_str()));
                        root = base.as_ref();
                    }
                    MirPlace::Index { base, index, site } => {
                        steps.push(IndexStep::Index(index.as_ref(), *site));
                        root = base.as_ref();
                    }
                    _ => break,
                }
            }
            let (mut list, mut list_ty) = match root {
                MirPlace::Local { id, .. } => (
                    read_local(builder, id.0, local_vars),
                    local_vars[&id.0].2.clone(),
                ),
                MirPlace::Temp(id) => (
                    builder.use_var(temp_vars[&id.0].0),
                    temp_vars[&id.0].2.clone(),
                ),
                _ => return Err("unsupported CFG list base".to_string()),
            };
            // Each intermediate `map[k]` lookup returns an owned copy that must be released
            // once the final element read completes (matching `eval_field`).
            let mut owned_intermediates: Vec<(Value, Ty)> = Vec::new();
            for step in steps.into_iter().rev() {
                match step {
                    IndexStep::Field(field) => {
                        let (offset, fty) = meta
                            .record_slot(&list_ty, field)
                            .ok_or_else(|| format!("unknown field '{field}' in CFG list base"))?;
                        list = load_layout_value(&mut *builder, list, offset as i32, &fty);
                        list_ty = fty;
                    }
                    IndexStep::Index(idx, step_site) => {
                        let from_map = matches!(list_ty, Ty::Map { .. });
                        let (elem_val, elem_ty) = index_list(
                            builder, list, &list_ty, idx, step_site, strings, local_vars, temp_vars,
                        )?;
                        if from_map && avocet_mir::needs_rc(&elem_ty) {
                            owned_intermediates.push((elem_val, elem_ty.clone()));
                        }
                        list = elem_val;
                        list_ty = elem_ty;
                    }
                }
            }
            let result = index_list(
                builder, list, &list_ty, index, site, strings, local_vars, temp_vars,
            )?;
            for (val, ty) in owned_intermediates.into_iter().rev() {
                emit_value_drop(builder, val, &ty);
            }
            Ok(result)
        };

        // `r.size.x`, `xs[i].name`: a field at the end of a path of records.
        let eval_field = |builder: &mut FunctionBuilder<'_>,
                          base: &MirPlace,
                          field: &String,
                          strings: &mut LocalStringSource<'_>,
                          local_vars: &HashMap<usize, (Variable, Type, Ty)>,
                          temp_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Result<(Value, Ty), String> {
            // `r.size.x`: load each record on the path from the root binding.
            let mut path = Vec::new();
            let mut root = base;
            while let MirPlace::Field { base, field } = root {
                path.push(field.as_str());
                root = base.as_ref();
            }
            let owned_index_base = matches!(root, MirPlace::Index { base, .. }
                if matches!(jit_ownership::cfg_place_ty(cfg, meta, base), Some(Ty::Map { .. })));
            let (mut base_ptr, mut base_ty) = match root {
                MirPlace::Local { id, .. } => (
                    read_local(builder, id.0, local_vars),
                    local_vars[&id.0].2.clone(),
                ),
                MirPlace::Temp(tid) => {
                    let (v, _, ref ty) = temp_vars[&tid.0];
                    (builder.use_var(v), ty.clone())
                }
                // `xs[i].name`: a field of a record element.
                MirPlace::Index { base, index, site } => eval_index(
                    builder,
                    base.as_ref(),
                    index,
                    *site,
                    strings,
                    local_vars,
                    temp_vars,
                )?,
                other => {
                    return Err(format!("unsupported CFG field base: {other}"));
                }
            };
            // `map[key]` is an owned copy (`avocet_map_get_owned_v1`). The Map place still holds
            // its value, so what the projection reads stays alive once the copy is released.
            let owned_root = (owned_index_base && avocet_mir::needs_rc(&base_ty))
                .then(|| (base_ptr, base_ty.clone()));
            let release_root = |builder: &mut FunctionBuilder<'_>| {
                if let Some((root, root_ty)) = &owned_root {
                    emit_value_drop(builder, *root, root_ty);
                }
            };
            for step in path.into_iter().rev() {
                let sname = target_type_name(&base_ty);
                let (field_offset, fty) = meta
                    .record_slot(&base_ty, step)
                    .ok_or_else(|| format!("unknown field '{sname}.{step}' in CFG"))?;
                base_ptr = load_layout_value(&mut *builder, base_ptr, field_offset as i32, &fty);
                base_ty = fty.clone();
            }
            let sname = target_type_name(&base_ty);
            // The low half of `Id<T>` packs `(generation << 32) | index`.
            if jit_ownership::arena_id(&base_ty) {
                let val = match field.as_str() {
                    "index" => {
                        let raw = builder.ins().ireduce(types::I64, base_ptr);
                        builder.ins().band_imm(raw, u32::MAX as i64)
                    }
                    "generation" => {
                        let shifted = builder.ins().ushr_imm(base_ptr, 32);
                        let raw = builder.ins().ireduce(types::I64, shifted);
                        builder.ins().band_imm(raw, u32::MAX as i64)
                    }
                    other => return Err(format!("unknown arena handle field '{other}'")),
                };
                return Ok((val, Ty::I64));
            }
            if field == "len" {
                let function = match base_ty {
                    Ty::Str => Some(rt.str_len),
                    Ty::List(_) => Some(rt.list_len),
                    Ty::Map { .. } => Some(core_refs["avocet_map_len"]),
                    _ => None,
                };
                if let Some(function) = function {
                    let call = builder.ins().call(function, &[base_ptr]);
                    let len = builder.inst_results(call)[0];
                    release_root(builder);
                    return Ok((len, Ty::I64));
                }
            }
            if let Ty::Tuple(elems) = &base_ty
                && let Some(ety) = field.parse::<usize>().ok().and_then(|i| {
                    elems.get(i).and_then(|ety| {
                        meta.record_slot(&base_ty, field)
                            .map(|(offset, _)| (offset, ety))
                    })
                })
            {
                let (offset, ety) = ety;
                let val = load_layout_value(builder, base_ptr, offset as i32, ety);
                release_root(builder);
                if jit_ownership::narrow_int(ety) {
                    return Ok((val, Ty::I64));
                }
                return Ok((val, ety.clone()));
            }
            let (field_offset, fty) = meta
                .record_slot(&base_ty, field)
                .ok_or_else(|| format!("unknown field '{sname}.{field}' in FBIP"))?;
            let offset = field_offset as i32;
            let val = load_layout_value(&mut *builder, base_ptr, offset, &fty);
            release_root(builder);
            // A narrow field is read into a word (see `cfg_body_supported`).
            if jit_ownership::narrow_int(&fty) {
                return Ok((val, Ty::I64));
            }
            Ok((val, fty.clone()))
        };

        let eval_place = |builder: &mut FunctionBuilder<'_>,
                          place: &MirPlace,
                          strings: &mut LocalStringSource<'_>,
                          local_vars: &HashMap<usize, (Variable, Type, Ty)>,
                          temp_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Result<(Value, Ty), String> {
            match place {
                MirPlace::Local { id, .. } => Ok((
                    read_local(builder, id.0, local_vars),
                    local_vars[&id.0].2.clone(),
                )),
                MirPlace::Temp(tid) => {
                    let (v, _, ref ty) = temp_vars[&tid.0];
                    Ok((builder.use_var(v), ty.clone()))
                }
                MirPlace::ReturnSlot => Ok((builder.use_var(ret_var), cfg.return_type.clone())),
                MirPlace::Field { base, field } => {
                    eval_field(builder, base, field, strings, local_vars, temp_vars)
                }
                // `r.items[i]`: an element of a list field.
                MirPlace::Index { base, index, site } => {
                    eval_index(builder, base, index, *site, strings, local_vars, temp_vars)
                }
            }
        };

        let eval_op = |builder: &mut FunctionBuilder<'_>,
                       op: &MirOperand,
                       strings: &mut LocalStringSource<'_>,
                       local_vars: &HashMap<usize, (Variable, Type, Ty)>,
                       temp_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Result<(Value, Ty), String> {
            match op {
                MirOperand::Place(p) => eval_place(builder, p, strings, local_vars, temp_vars),
                MirOperand::ConstInt(s) => Ok((
                    builder.ins().iconst(types::I64, parse_int_literal(s)?),
                    Ty::I64,
                )),
                MirOperand::ConstU64(s) => Ok((
                    builder.ins().iconst(types::I64, parse_int_literal(s)?),
                    Ty::U64,
                )),
                MirOperand::ConstFloat(s) => Ok((
                    builder.ins().f64const(parse_float_literal::<f64>(s)?),
                    Ty::F64,
                )),
                MirOperand::ConstFloat32(s) => Ok((
                    builder.ins().f32const(parse_float_literal::<f32>(s)?),
                    Ty::F32,
                )),
                MirOperand::ConstBool(b) => {
                    Ok((builder.ins().iconst(types::I64, i64::from(*b)), Ty::Bool))
                }
                MirOperand::ConstNone | MirOperand::ConstUnit => {
                    Ok((builder.ins().iconst(types::I64, 0), Ty::I64))
                }
                MirOperand::ConstStr(s) => {
                    Ok((strings.emit_static_string(builder, ptr_ty, s)?, Ty::Str))
                }
                // Only reaches here as the owned argument of `Some`/`Ok`/`Err`.
                MirOperand::EnumVariant { name, .. } => {
                    let (enum_name, variant) = name
                        .rsplit_once('.')
                        .ok_or_else(|| format!("malformed enum variant '{name}'"))?;
                    let (tag, _) = meta
                        .enum_variant_tag(None, enum_name, variant)
                        .ok_or_else(|| format!("unknown enum variant '{name}'"))?;
                    let tag = builder.ins().iconst(types::I64, tag);
                    let arity = builder.ins().iconst(types::I64, 0);
                    let call = builder.ins().call(rt.tagged_alloc, &[tag, arity]);
                    let ty = Ty::Named {
                        name: enum_name.to_string(),
                        args: Vec::new(),
                    };
                    Ok((builder.inst_results(call)[0], ty))
                }
                other => Err(format!("unsupported operand in FBIP CFG: {other}")),
            }
        };

        let emit_compound = |builder: &mut FunctionBuilder<'_>,
                             inst: &MirInst,
                             op: AssignOp,
                             lhs,
                             rhs,
                             ty: &Ty| {
            let binary = match op {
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
                _ => return Err("unsupported CFG compound assignment operator".to_string()),
            };
            if ty.is_int()
                && matches!(
                    binary,
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
                )
            {
                return Ok(emit_checked_integer_binop(
                    builder,
                    rt.trap,
                    rt.riscv64,
                    ret_clif_ty,
                    binary,
                    lhs,
                    rhs,
                    *ty == Ty::U64,
                    arithmetic_checks.get(&(inst as *const MirInst)).copied(),
                    division_checks.get(&(inst as *const MirInst)).copied(),
                ));
            }
            if ty.is_int() {
                return Ok(emit_cfg_bitop(builder, binary, lhs, rhs, ty));
            }
            emit_cfg_binop(builder, binary, lhs, rhs, ty.is_float())
        };

        // The address of each heap field or element passed by `mut`. Copy-on-write has run and
        // evaluating the arguments checked the indexes, so the call updates it in place.
        let mut_arg_addresses = |builder: &mut FunctionBuilder<'_>,
                                 args: &[avocet_mir::MirCfgArg],
                                 strings: &mut LocalStringSource<'_>,
                                 local_vars: &HashMap<usize, (Variable, Type, Ty)>,
                                 temp_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Result<HashMap<usize, Value>, String> {
            let mut addresses = HashMap::new();
            for (i, arg) in args.iter().enumerate().filter(|(_, arg)| arg.pass_by_mut) {
                let address = match &arg.operand {
                    MirOperand::Place(MirPlace::Field { base, field }) => {
                        let (record, ty) =
                            eval_place(builder, base, strings, local_vars, temp_vars)?;
                        let (offset, _) = meta
                            .record_slot(&ty, field)
                            .ok_or_else(|| format!("unknown field '{field}' of {ty}"))?;
                        builder.ins().iadd_imm(record, offset as i64)
                    }
                    MirOperand::Place(MirPlace::Index { base, index, .. }) => {
                        let (list, ty) = eval_place(builder, base, strings, local_vars, temp_vars)?;
                        let Ty::List(elem) = ty else {
                            return Err(format!("unsupported native 'mut' element of {ty}"));
                        };
                        let (index, _) = eval_op(builder, index, strings, local_vars, temp_vars)?;
                        let data = builder.ins().load(
                            ptr_ty,
                            MemFlags::trusted(),
                            list,
                            avocet_rt::AVOCET_LIST_DATA_OFFSET as i32,
                        );
                        list_elem_addr(
                            builder,
                            data,
                            index,
                            list_element_stride(&elem, meta.structs),
                        )
                    }
                    _ => continue,
                };
                addresses.insert(i, address);
            }
            Ok(addresses)
        };

        // MVS copy-on-write: before an in-place update writes into the record, tuple, list or
        // pool in `place`, a shared one is replaced by a copy of its own
        // (`avocet_mir::uniqueness`).
        let emit_make_unique = |builder: &mut FunctionBuilder<'_>,
                                place: &MirPlace,
                                strings: &mut LocalStringSource<'_>,
                                local_vars: &HashMap<usize, (Variable, Type, Ty)>,
                                temp_vars: &HashMap<usize, (Variable, Type, Ty)>|
         -> Result<(), String> {
            let (old, ty) = eval_place(builder, place, strings, local_vars, temp_vars)?;
            let (_, done) = jit_cow::branch_if_shared(builder, old);
            let copy =
                jit_cow::copy_value(builder, &rt, &cow, meta, old, &ty, ret_clif_ty, |builder| {
                    emit_value_drop(builder, old, &ty)
                })?;
            match place {
                MirPlace::Local { id, .. } => write_local(builder, id.0, copy, local_vars),
                MirPlace::Temp(id) => builder.def_var(temp_vars[&id.0].0, copy),
                MirPlace::Field { base, field } => {
                    let (record, record_ty) =
                        eval_place(builder, base, strings, local_vars, temp_vars)?;
                    let offset = meta
                        .record_slot(&record_ty, field)
                        .map(|(offset, _)| offset)
                        .ok_or_else(|| format!("unknown field '{field}' of {record_ty}"))?;
                    builder
                        .ins()
                        .store(MemFlags::new(), copy, record, offset as i32);
                }
                MirPlace::Index { base, index, .. } => {
                    let (list, _) = eval_place(builder, base, strings, local_vars, temp_vars)?;
                    let index = match index.as_ref() {
                        MirOperand::ConstInt(raw) => {
                            builder.ins().iconst(types::I64, parse_int_literal(raw)?)
                        }
                        MirOperand::Place(p) => {
                            eval_place(builder, p, strings, local_vars, temp_vars)?.0
                        }
                        other => return Err(format!("unsupported copy-on-write index {other}")),
                    };
                    let Ty::List(elem_ty) = jit_ownership::cfg_place_ty(cfg, meta, base)
                        .unwrap_or(Ty::List(Box::new(Ty::I64)))
                    else {
                        return Err("indexed copy-on-write base is not a list".into());
                    };
                    let stride = list_element_stride(&elem_ty, meta.structs);
                    if stride > 8 {
                        let slot = builder.create_sized_stack_slot(StackSlotData::new(
                            StackSlotKind::ExplicitSlot,
                            stride as u32,
                            3,
                        ));
                        builder.ins().stack_store(copy, slot, 0);
                        let value_ptr = builder.ins().stack_addr(ptr_ty, slot, 0);
                        let size = builder.ins().iconst(types::I64, stride as i64);
                        builder
                            .ins()
                            .call(rt.list_set_bytes, &[list, index, value_ptr, size]);
                    } else {
                        builder.ins().call(rt.list_set, &[list, index, copy]);
                    }
                }
                MirPlace::ReturnSlot => {
                    return Err("copy-on-write of the return slot".to_string());
                }
            }
            builder.ins().jump(done, &[]);
            builder.switch_to_block(done);
            Ok(())
        };

        // Callees borrow or consume heap arguments and return an owned result. Perceus has
        // already inserted the `dup`/`drop` instructions for each argument's mode.
        // In the JIT a callee reports a contract violation through the trap state; unwind
        // like the tree translator does, leaving teardown to reclaim the live values.
        let emit_call = |builder: &mut FunctionBuilder<'_>,
                         traps: &mut TrapTable,
                         strings: &mut LocalStringSource<'_>,
                         callee: &str,
                         args: &[(Value, Ty)],
                         result_ty: &Ty,
                         span: ByteSpan|
         -> Result<Value, String> {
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
                        if args.first().is_some_and(|(_, ty)| {
                            ty.named_type_name() == Some(avocet_ffi::FFI_VIEW)
                        }) =>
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
                        Some((builder.ins().iconst(types::I64, 0), false))
                    }
                    _ => None,
                }
            };
            if let Some((value, may_trap)) = ffi_call {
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
                return Ok(value);
            }
            if let Some((module, path)) = jit_py::module_call(callee) {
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
                let kind = builder
                    .ins()
                    .iconst(types::I64, jit_py::py_kind(jit_py::result_ok(result_ty)));
                let call = builder
                    .ins()
                    .call(rt.py_call, &[module, path, args_ptr, len, kind]);
                return Ok(builder.inst_results(call)[0]);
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
                return Ok(builder.inst_results(call)[0]);
            }
            if matches!(callee, "py.available" | "py.free_threaded" | "py.version") {
                let func = match callee {
                    "py.available" => rt.py_available,
                    "py.free_threaded" => rt.py_free_threaded,
                    _ => rt.py_version,
                };
                let call = builder.ins().call(func, &[]);
                let result = builder.inst_results(call)[0];
                return Ok(if callee == "py.version" {
                    result
                } else {
                    builder.ins().uextend(types::I64, result)
                });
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
                return Ok(builder.inst_results(call)[0]);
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
                return Ok(builder.inst_results(call)[0]);
            }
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
                return Ok(builder.inst_results(call)[0]);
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
                    let abi =
                        cranelift_codegen::ir::Signature::new(builder.func.signature.call_conv);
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
                return Ok(result);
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
                let missing_trap = if is_aot {
                    avocet_rt::aot::AotTrapKind::MapKeyNotFound.with_id(0)
                } else {
                    i64::from(traps.register_assertion(
                        assert_owner.to_string(),
                        span,
                        Some("map key not found".into()),
                    ))
                };
                return emit_map_read(
                    builder,
                    &rt,
                    &core_refs,
                    meta,
                    *map,
                    *key,
                    stored_ty,
                    MapReadMode::Index {
                        missing_trap,
                        ret_clif_ty,
                    },
                    ptr_ty,
                );
            }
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
                    return Ok(handle);
                }
                let (_, target_ret) = &meta.cfg_callees[target];
                let variant = jit_task::timeout_variant(meta, target_ret)
                    .ok_or("timeout requires str or an error enum with Timeout(str)")?;
                let output = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    16,
                    3,
                ));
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
                return Ok(builder.block_params(done)[0]);
            }
            if callee == "task.__cancel" {
                builder
                    .ins()
                    .call(core_refs["avocet_task_scope_cancel"], &[args[0].0]);
                return Ok(builder.ins().iconst(types::I64, 0));
            }
            if callee == "task.__await" {
                let slot = builder.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    16,
                    3,
                ));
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
                return Ok(builder.block_params(joined)[0]);
            }
            if callee == "task.is_cancelled" {
                let call = builder
                    .ins()
                    .call(core_refs["avocet_task_current_cancelled"], &[]);
                return Ok(builder.inst_results(call)[0]);
            }
            if matches!(callee, "$print" | "$println") {
                let [(value, ty)] = args else {
                    return Err("print expects one argument in native CFG".to_string());
                };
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
                return Ok(builder.ins().iconst(types::I64, 0));
            }
            if let Some(symbol) = jit_json::runtime_symbol(callee) {
                let [(value, _)] = args else {
                    return Err("JSON expects one argument".into());
                };
                let (_, encoded_ty) = callee.split_once('$').expect("typed JSON call");
                let ty = serde_json::from_str(encoded_ty).map_err(|error| error.to_string())?;
                let schema = jit_json::descriptor(callee, meta.structs)?.expect("typed JSON call");
                let schema = strings.emit_static_string(builder, ptr_ty, &schema)?;
                let value = match (&ty, builder.func.dfg.value_type(*value)) {
                    (Ty::F32, types::F64) => builder.ins().fdemote(types::F32, *value),
                    (Ty::F64, types::F32) => builder.ins().fpromote(types::F64, *value),
                    _ => *value,
                };
                let word = float_to_word(builder, value);
                let call = builder.ins().call(core_refs[symbol], &[word, schema]);
                return Ok(builder.inst_results(call)[0]);
            }
            let sys_ref = |op: jit_ownership::SysOp| match op.symbol() {
                Some(symbol) => core_refs
                    .get(symbol)
                    .copied()
                    .map(Some)
                    .ok_or_else(|| format!("runtime symbol '{symbol}' was not imported")),
                None => Ok(None),
            };
            if let Some(op) = jit_ownership::native_sys_call(callee) {
                let values: Vec<Value> = args.iter().map(|(value, _)| *value).collect();
                return jit_sys::emit_sys_op(builder, op, &values, sys_ref(op)?);
            }
            if let Some(method) = callee.strip_prefix('.') {
                use jit_ownership::NativeMethod;
                let (kind, ..) = args
                    .first()
                    .and_then(|(_, recv_ty)| jit_ownership::native_method(recv_ty, method))
                    .ok_or_else(|| format!("unsupported native CFG method '{method}'"))?;
                if let NativeMethod::Sys(op) = kind {
                    let values: Vec<Value> = args.iter().map(|(value, _)| *value).collect();
                    return jit_sys::emit_sys_op(builder, op, &values, sys_ref(op)?);
                }
                if kind == NativeMethod::DurationDiv {
                    let [(value, ty), (divisor, _)] = args else {
                        return Err("Duration.div expects one argument".into());
                    };
                    let operand = |traps: &TrapTable, id: u32| {
                        if is_aot {
                            traps.aot_operand(id)
                        } else {
                            i64::from(id)
                        }
                    };
                    let overflow = traps.register_integer_overflow(span, ty.to_string());
                    let zero = traps.register_division_by_zero(span);
                    return Ok(emit_checked_integer_binop(
                        builder,
                        rt.trap,
                        rt.riscv64,
                        ret_clif_ty,
                        BinaryOp::Div,
                        *value,
                        *divisor,
                        false,
                        Some(operand(traps, overflow)),
                        Some(operand(traps, zero)),
                    ));
                }
                if let NativeMethod::Arena(op) = kind {
                    use jit_ownership::ArenaOp;
                    let elem = jit_ownership::pool_elem(&args[0].1)
                        .ok_or("arena method without a pool receiver")?;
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
                        let (slot, canary) =
                            create_map_value_staging_slot(builder, &layout, ptr_ty);
                        store_layout_value(builder, value, slot, 0, &elem);
                        (slot, canary)
                    };
                    let verify = |builder: &mut FunctionBuilder<'_>, slot, canary| {
                        if canary {
                            emit_verify_map_slot_canary(
                                builder,
                                &rt,
                                slot,
                                layout.size,
                                Some(ret_clif_ty),
                            );
                        }
                    };
                    let pool = args[0].0;
                    let zero = builder.ins().iconst(types::I64, 0);
                    return Ok(match op {
                        ArenaOp::Insert => {
                            let (value, canary) = stage(builder, args[1].0);
                            let id_slot = builder.create_sized_stack_slot(StackSlotData::new(
                                StackSlotKind::ExplicitSlot,
                                16,
                                3,
                            ));
                            let id_out = builder.ins().stack_addr(ptr_ty, id_slot, 0);
                            let status =
                                call(builder, runtime(op.symbol())?, &[pool, value, id_out])
                                    .unwrap_or(zero);
                            let trap_id = traps.register_pool_identity_exhausted(
                                span,
                                "pool_slot_identity_exhausted",
                                "Pool.insert",
                            );
                            let operand = if is_aot_src {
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
                                call(builder, runtime(symbol)?, &[pool, id_pool, id_raw, word])
                                    .unwrap_or(zero);
                            // The word entry returns only `ARENA_OK`, `ARENA_STALE` (both go on)
                            // or `ARENA_INVALID`, so one comparison leaves the hot path.
                            let invalid = builder.ins().icmp_imm(
                                IntCC::Equal,
                                status,
                                i64::from(avocet_rt::ARENA_INVALID),
                            );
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
                            let live =
                                emit_pool_handle_check(builder, rt.trap, ret_clif_ty, status);
                            verify(builder, value, canary);
                            // The slot holds the displaced value, or the rejected one of a
                            // stale handle.
                            if rc {
                                let old = load_layout_value(builder, value, 0, &elem);
                                emit_value_drop(builder, old, &elem);
                            }
                            builder.ins().uextend(types::I64, live)
                        }
                        ArenaOp::Get | ArenaOp::Remove => {
                            let (id_pool, id_raw) = split_id(builder, args[1].0);
                            let (out, canary) =
                                create_map_value_staging_slot(builder, &layout, ptr_ty);
                            let status = call(
                                builder,
                                runtime(op.symbol())?,
                                &[pool, id_pool, id_raw, out],
                            )
                            .unwrap_or(zero);
                            let live =
                                emit_pool_handle_check(builder, rt.trap, ret_clif_ty, status);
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
                            let some = emit_map_make_some(builder, &rt, meta, &optional, value);
                            builder.ins().jump(merge_bb, &[some]);
                            builder.switch_to_block(merge_bb);
                            builder.block_params(merge_bb)[0]
                        }
                        ArenaOp::Contains => {
                            let (id_pool, id_raw) = split_id(builder, args[1].0);
                            call(builder, runtime(op.symbol())?, &[pool, id_pool, id_raw])
                                .unwrap_or(zero)
                        }
                        ArenaOp::Len => {
                            call(builder, runtime(op.symbol())?, &[pool]).unwrap_or(zero)
                        }
                        ArenaOp::IsEmpty => {
                            let len = call(builder, runtime(op.symbol())?, &[pool]).unwrap_or(zero);
                            let empty = builder.ins().icmp_imm(IntCC::Equal, len, 0);
                            builder.ins().uextend(types::I64, empty)
                        }
                        ArenaOp::Clear => {
                            builder.ins().call(runtime(op.symbol())?, &[pool]);
                            zero
                        }
                    });
                }
                if let NativeMethod::MapKeys(stride) = kind {
                    let [(map, Ty::Map { .. })] = args else {
                        return Err("invalid Map.keys arguments".into());
                    };
                    let stride = builder.ins().iconst(types::I64, stride as i64);
                    let call = builder
                        .ins()
                        .call(core_refs["avocet_map_keys_v1"], &[*map, stride]);
                    return Ok(builder.inst_results(call)[0]);
                }
                if kind == NativeMethod::ListInsert {
                    let [(list, Ty::List(elem_ty)), (index, _), (element, element_ty)] = args
                    else {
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
                    return Ok(builder.ins().iconst(types::I64, 0));
                }
                if matches!(kind, NativeMethod::ListPop | NativeMethod::ListRemove) {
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
                    let some = if jit_ffi::is_niche_optional(result_ty) {
                        builder.ins().stack_load(optional_clif_ty, slot, 0)
                    } else if stride > 8 {
                        let payload = builder.ins().stack_load(clif_val_ty(elem_ty), slot, 0);
                        let box_size =
                            jit_ownership::tagged_box_size(meta, result_ty).unwrap_or(24);
                        emit_tagged_box_new(builder, &rt, box_size, 1, payload)
                    } else {
                        let payload = builder.ins().stack_load(types::I64, slot, 0);
                        emit_tagged_box_new(builder, &rt, 16, 1, payload)
                    };
                    builder.ins().jump(join, &[some]);
                    builder.switch_to_block(no_value);
                    let none = zero_value(builder, optional_clif_ty);
                    builder.ins().jump(join, &[none]);
                    builder.switch_to_block(join);
                    return Ok(builder.block_params(join)[0]);
                }
                if kind == NativeMethod::ListClear {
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
                        emit_value_drop(builder, value, elem_ty);
                    }
                    builder.ins().jump(continue_bb, &[]);
                    builder.switch_to_block(continue_bb);
                    builder.ins().jump(head, &[]);
                    builder.switch_to_block(done);
                    return Ok(builder.ins().iconst(types::I64, 0));
                }
                if matches!(kind, NativeMethod::MapGet | NativeMethod::MapRemove) {
                    let [(map, Ty::Map { .. }), (key, _)] = args else {
                        return Err("invalid Map.get arguments".into());
                    };
                    let Ty::Map { value, .. } = &args[0].1 else {
                        unreachable!("receiver checked above")
                    };
                    let map = *map;
                    let runtime_fn = if kind == NativeMethod::MapGet {
                        "avocet_map_get_owned_v1"
                    } else {
                        "avocet_map_remove_owned_v1"
                    };
                    return emit_map_read(
                        builder,
                        &rt,
                        &core_refs,
                        meta,
                        map,
                        *key,
                        value,
                        MapReadMode::Optional {
                            runtime_fn,
                            result_ty,
                            ret_clif_ty,
                        },
                        ptr_ty,
                    );
                }
                let function = match kind {
                    NativeMethod::StrLen => rt.str_len,
                    NativeMethod::StrContains => rt.str_contains,
                    NativeMethod::StrStartsWith => rt.str_starts_with,
                    NativeMethod::ListLen => rt.list_len,
                    NativeMethod::ListPush => rt.list_push,
                    NativeMethod::ListInsert
                    | NativeMethod::ListPop
                    | NativeMethod::ListRemove
                    | NativeMethod::ListClear => unreachable!("handled above"),
                    NativeMethod::Core(symbol) | NativeMethod::CoreShared(symbol) => *core_refs
                        .get(symbol)
                        .ok_or_else(|| format!("runtime symbol '{symbol}' was not imported"))?,
                    NativeMethod::Sys(_)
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
                        avocet_rt::core_fn_index(symbol)
                            .map_or(&[], |idx| avocet_rt::CORE_FNS[idx].params)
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
                    return Ok(builder.ins().iconst(types::I64, 0));
                }
                // Runtime helpers take every other argument as a 64-bit word.
                let values: Vec<Value> = args
                    .iter()
                    .enumerate()
                    .map(|(i, &(value, ref ty))| {
                        let float_abi =
                            matches!(float_params.get(i), Some(avocet_rt::CoreAbi::F64));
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
                    None => builder.ins().iconst(types::I64, 0),
                };
                // A copied list of heap values shares its elements with the receiver.
                if let NativeMethod::CoreShared(_) = kind
                    && let Some((_, Ty::List(elem))) = args.first()
                    && avocet_mir::needs_rc(elem)
                {
                    builder.ins().call(rt.list_dup_elems, &[result]);
                }
                return Ok(result);
            }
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
            if !is_aot {
                let site = traps.register_call_site(span);
                let site = builder.ins().iconst(types::I64, i64::from(site));
                builder.ins().call(rt.set_cs, &[site]);
            }
            let call = builder.ins().call(callee_ref, &values);
            let result = builder.inst_results(call)[0];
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
        };

        for (bb_idx, bb) in cfg.blocks.iter().enumerate() {
            if bb_idx > 0 {
                builder.switch_to_block(blocks[bb_idx]);
            }
            // In AOT mode, fuse `tok = DropReuse(old_p)` + `SwitchReuse(tok, reuse_bb, cow_bb)`
            // into a SINGLE header check (`*(old_ptr - 8) == 0 -> reuse_bb`) and mark CoW cold!
            let fused_reuse = if is_aot {
                if let (
                    Some(MirInst::Assign {
                        place: tok_place,
                        rvalue:
                            MirRvalue::DropReuse {
                                place: old_p,
                                type_name,
                            },
                        ..
                    }),
                    MirTerminator::SwitchReuse {
                        token: MirOperand::Place(sw_place),
                        reuse_bb,
                        cow_bb,
                    },
                ) = (bb.insts.last(), &bb.terminator)
                {
                    // A reused record releases the heap fields it does not keep, which the
                    // unfused `DropReuse` emission does.
                    if sw_place == tok_place
                        && reuse_released_fields(cfg, meta, tok_place, type_name).is_empty()
                    {
                        Some((tok_place, old_p, *reuse_bb, *cow_bb))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };
            let inst_limit = if fused_reuse.is_some() {
                bb.insts.len() - 1
            } else {
                bb.insts.len()
            };
            for inst in &bb.insts[..inst_limit] {
                match inst {
                    MirInst::ContractCheck {
                        kind:
                            avocet_mir::ContractCheckKind::Assert
                            | avocet_mir::ContractCheckKind::Requires,
                        operand: Some(condition),
                        ..
                    } => {
                        let (cond, _) = eval_op(
                            &mut builder,
                            condition,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        let operand = assert_traps[&(inst as *const MirInst)];
                        let pass = builder.create_block();
                        let fail = builder.create_block();
                        builder.set_cold_block(fail);
                        builder.ins().brif(cond, pass, &[], fail, &[]);
                        builder.switch_to_block(fail);
                        let id = builder.ins().iconst(types::I64, operand);
                        builder.ins().call(rt.trap, &[id]);
                        let zero = zero_value(&mut builder, ret_clif_ty);
                        builder.ins().return_(&[zero]);
                        builder.switch_to_block(pass);
                    }
                    MirInst::ContractCheck {
                        target: Some(target),
                        operand: record,
                        ..
                    } if invariant_checks.contains_key(&(inst as *const MirInst)) => {
                        let (operand, def, inv) = invariant_checks[&(inst as *const MirInst)];
                        // `field_assign` checks name the changed record; `construct` checks the
                        // temp the struct literal built.
                        let ptr = if let Some(MirOperand::Place(record)) = record {
                            eval_place(
                                &mut builder,
                                record,
                                &mut local_strings,
                                &local_vars,
                                &temp_vars,
                            )?
                            .0
                        } else {
                            let temp: usize = target
                                .strip_prefix("_t")
                                .and_then(|n| n.parse().ok())
                                .ok_or_else(|| {
                                    format!("invariant target '{target}' is not a temp")
                                })?;
                            builder.use_var(temp_vars[&temp].0)
                        };
                        let record_ty = Ty::Named {
                            name: def.name.clone(),
                            args: Vec::new(),
                        };
                        let fields: Vec<(Value, Ty)> = def
                            .fields
                            .iter()
                            .enumerate()
                            .map(|(i, f)| {
                                let offset = meta.record_offset(&record_ty, i)?;
                                let value = load_layout_value(&mut builder, ptr, offset, &f.ty);
                                Ok((value, f.ty.clone()))
                            })
                            .collect::<Result<_, String>>()?;
                        let (cond, _) = emit_invariant_condition(
                            &mut builder,
                            &inv.condition,
                            &fields,
                            &rt,
                            &mut local_strings,
                            ptr_ty,
                            ret_clif_ty,
                            traps,
                            is_aot_src,
                        )?;
                        let pass = builder.create_block();
                        let fail = builder.create_block();
                        builder.set_cold_block(fail);
                        builder.ins().brif(cond, pass, &[], fail, &[]);
                        builder.switch_to_block(fail);
                        let id = builder.ins().iconst(types::I64, operand);
                        builder.ins().call(rt.trap, &[id]);
                        let zero = zero_value(&mut builder, ret_clif_ty);
                        builder.ins().return_(&[zero]);
                        builder.switch_to_block(pass);
                    }
                    MirInst::StorageLive { .. }
                    | MirInst::StorageDead { .. }
                    | MirInst::ContractCheck { .. }
                    | MirInst::DeferCleanup { .. } => {}
                    MirInst::Dup { place, .. } => {
                        let (val, _) = eval_place(
                            &mut builder,
                            place,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        builder.ins().call(rt.dup, &[val]);
                    }
                    MirInst::Drop { place, ty } => {
                        if let MirPlace::Temp(tid) = place
                            && par_lambda_temps.contains_key(&tid.0)
                        {
                            continue;
                        }
                        let (val, _) = eval_place(
                            &mut builder,
                            place,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        if fused_dot_inputs.is_some() {
                            fused_dot_drops.push((val, ty.clone()));
                        } else {
                            emit_value_drop(&mut builder, val, ty);
                        }
                    }
                    MirInst::MakeUnique { place, .. } => {
                        emit_make_unique(
                            &mut builder,
                            place,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                    }
                    MirInst::ListMove {
                        dst,
                        dst_index,
                        src,
                        src_index,
                        site,
                        ..
                    } => {
                        let (dst_list, _) = eval_place(
                            &mut builder,
                            dst,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        let (src_list, _) = eval_place(
                            &mut builder,
                            src,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        let (dst_idx, _) = eval_op(
                            &mut builder,
                            dst_index,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        let (src_idx, _) = eval_op(
                            &mut builder,
                            src_index,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        for (list, index) in [(dst_list, dst_idx), (src_list, src_idx)] {
                            let len_ptr = builder
                                .ins()
                                .iadd_imm(list, avocet_rt::AVOCET_LIST_LEN_OFFSET as i64);
                            let len = builder.ins().load(types::I64, MemFlags::new(), len_ptr, 0);
                            let valid = builder.ins().icmp(IntCC::UnsignedLessThan, index, len);
                            let pass = builder.create_block();
                            let fail = builder.create_block();
                            builder.set_cold_block(fail);
                            builder.ins().brif(valid, pass, &[], fail, &[]);
                            builder.switch_to_block(fail);
                            let line = builder.ins().iconst(types::I32, i64::from(site.0));
                            let col = builder.ins().iconst(types::I32, i64::from(site.1));
                            builder.ins().call(rt.list_bounds, &[index, len, line, col]);
                            if let Some(id) = bounds_id {
                                let id = builder.ins().iconst(types::I64, i64::from(id));
                                builder.ins().call(rt.trap, &[id]);
                            }
                            let zero = zero_value(&mut builder, ret_clif_ty);
                            builder.ins().return_(&[zero]);
                            builder.switch_to_block(pass);
                        }
                        let src_data_field = builder
                            .ins()
                            .iadd_imm(src_list, avocet_rt::AVOCET_LIST_DATA_OFFSET as i64);
                        let src_data =
                            builder
                                .ins()
                                .load(ptr_ty, MemFlags::new(), src_data_field, 0);
                        let src_off = builder.ins().imul_imm(src_idx, 8);
                        let src_addr = builder.ins().iadd(src_data, src_off);
                        let word = builder.ins().load(types::I64, MemFlags::new(), src_addr, 0);
                        let dst_data_field = builder
                            .ins()
                            .iadd_imm(dst_list, avocet_rt::AVOCET_LIST_DATA_OFFSET as i64);
                        let dst_data =
                            builder
                                .ins()
                                .load(ptr_ty, MemFlags::new(), dst_data_field, 0);
                        let dst_off = builder.ins().imul_imm(dst_idx, 8);
                        let dst_addr = builder.ins().iadd(dst_data, dst_off);
                        builder.ins().store(MemFlags::new(), word, dst_addr, 0);
                    }
                    MirInst::CompoundAssign {
                        place:
                            MirPlace::Field {
                                base: field_base,
                                field,
                            },
                        op,
                        operand,
                        ..
                    } => {
                        let (base_ptr, base_ty) = eval_place(
                            &mut builder,
                            field_base,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        let (field_offset, fty) = meta
                            .record_slot(&base_ty, field)
                            .ok_or_else(|| format!("unknown field '{field}' of {base_ty}"))?;
                        let offset = field_offset as i32;
                        let lhs = load_layout_value(&mut builder, base_ptr, offset, &fty);
                        let (rhs, _) = eval_op(
                            &mut builder,
                            operand,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                            let MirInst::CompoundAssign {
                                operand_ty,
                                place_ty,
                                ..
                            } = inst
                            else {
                                unreachable!()
                            };
                            emit_checked_shift(
                                &mut builder,
                                rt.record_shift_context,
                                rt.trap,
                                ret_clif_ty,
                                rhs,
                                place_ty,
                                operand_ty,
                                integer_bit_width(place_ty),
                                shift_checks
                                    .get(&(inst as *const MirInst))
                                    .copied()
                                    .unwrap_or(0),
                            );
                        }
                        let mut result = if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign)
                        {
                            let MirInst::CompoundAssign { place_ty, .. } = inst else {
                                unreachable!()
                            };
                            emit_cfg_bitop(
                                &mut builder,
                                if *op == AssignOp::ShlAssign {
                                    BinaryOp::Shl
                                } else {
                                    BinaryOp::Shr
                                },
                                lhs,
                                rhs,
                                place_ty,
                            )
                        } else {
                            emit_compound(&mut builder, inst, *op, lhs, rhs, &fty)?
                        };
                        if let Some(&check) = narrow_checks.get(&(inst as *const MirInst)) {
                            emit_native_narrow_check(
                                &mut builder,
                                rt.trap,
                                ret_clif_ty,
                                result,
                                check,
                            );
                        }
                        if matches!(base_ty, Ty::Tuple(_)) {
                            result = float_to_word(&mut builder, result);
                            builder
                                .ins()
                                .store(MemFlags::new(), result, base_ptr, offset);
                        } else {
                            // A narrow field is stored at its own width.
                            store_layout_value(&mut builder, result, base_ptr, offset, &fty);
                        }
                    }
                    MirInst::CompoundAssign {
                        place: place @ MirPlace::Index { base, index, .. },
                        op,
                        operand,
                        ..
                    } => {
                        let (lhs, elem_ty) = eval_place(
                            &mut builder,
                            place,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        let (rhs, _) = eval_op(
                            &mut builder,
                            operand,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                            let MirInst::CompoundAssign {
                                operand_ty,
                                place_ty,
                                ..
                            } = inst
                            else {
                                unreachable!()
                            };
                            emit_checked_shift(
                                &mut builder,
                                rt.record_shift_context,
                                rt.trap,
                                ret_clif_ty,
                                rhs,
                                place_ty,
                                operand_ty,
                                integer_bit_width(place_ty),
                                shift_checks
                                    .get(&(inst as *const MirInst))
                                    .copied()
                                    .unwrap_or(0),
                            );
                        }
                        let result = if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                            let MirInst::CompoundAssign { place_ty, .. } = inst else {
                                unreachable!()
                            };
                            emit_cfg_bitop(
                                &mut builder,
                                if *op == AssignOp::ShlAssign {
                                    BinaryOp::Shl
                                } else {
                                    BinaryOp::Shr
                                },
                                lhs,
                                rhs,
                                place_ty,
                            )
                        } else {
                            emit_compound(&mut builder, inst, *op, lhs, rhs, &elem_ty)?
                        };
                        if let Some(&check) = narrow_checks.get(&(inst as *const MirInst)) {
                            emit_native_narrow_check(
                                &mut builder,
                                rt.trap,
                                ret_clif_ty,
                                result,
                                check,
                            );
                        }
                        let (list, _) = eval_place(
                            &mut builder,
                            base,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        let (index, _) = eval_op(
                            &mut builder,
                            index,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        let bits = float_to_word(&mut builder, result);
                        builder.ins().call(rt.list_set, &[list, index, bits]);
                    }
                    MirInst::CompoundAssign {
                        place, op, operand, ..
                    } => {
                        let (lhs, dst_ty) = match place {
                            MirPlace::Local { id, .. } => (
                                read_local(&mut builder, id.0, &local_vars),
                                &local_vars[&id.0].2,
                            ),
                            MirPlace::Temp(tid) => {
                                let (var, _, ref ty) = temp_vars[&tid.0];
                                (builder.use_var(var), ty)
                            }
                            _ => {
                                return Err(
                                    "unsupported CFG compound assignment target".to_string()
                                );
                            }
                        };
                        let (rhs, _) = eval_op(
                            &mut builder,
                            operand,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                            let MirInst::CompoundAssign {
                                operand_ty,
                                place_ty,
                                ..
                            } = inst
                            else {
                                unreachable!()
                            };
                            emit_checked_shift(
                                &mut builder,
                                rt.record_shift_context,
                                rt.trap,
                                ret_clif_ty,
                                rhs,
                                place_ty,
                                operand_ty,
                                integer_bit_width(place_ty),
                                shift_checks
                                    .get(&(inst as *const MirInst))
                                    .copied()
                                    .unwrap_or(0),
                            );
                        }
                        let result = if matches!(op, AssignOp::ShlAssign | AssignOp::ShrAssign) {
                            let MirInst::CompoundAssign { place_ty, .. } = inst else {
                                unreachable!()
                            };
                            emit_cfg_bitop(
                                &mut builder,
                                if *op == AssignOp::ShlAssign {
                                    BinaryOp::Shl
                                } else {
                                    BinaryOp::Shr
                                },
                                lhs,
                                rhs,
                                place_ty,
                            )
                        } else {
                            emit_compound(&mut builder, inst, *op, lhs, rhs, dst_ty)?
                        };
                        if let Some(&check) = narrow_checks.get(&(inst as *const MirInst)) {
                            emit_native_narrow_check(
                                &mut builder,
                                rt.trap,
                                ret_clif_ty,
                                result,
                                check,
                            );
                        }
                        match place {
                            MirPlace::Local { id, .. } => {
                                write_local(&mut builder, id.0, result, &local_vars);
                            }
                            MirPlace::Temp(tid) => {
                                builder.def_var(temp_vars[&tid.0].0, result);
                            }
                            _ => unreachable!(),
                        }
                    }
                    // RFC-0004 rule 1: the native C call pins its list arguments itself, after
                    // the `make_unique` of a `mut` list that follows `ffi_pin` in the CFG.
                    MirInst::FfiPin { .. } | MirInst::FfiUnpin { .. } => {}
                    MirInst::PromoteAtomic { place, ty, .. } => {
                        let (val, _) = eval_place(
                            &mut builder,
                            place,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        jit_task::promote_capture(
                            meta,
                            &mut builder,
                            val,
                            ty,
                            rt.promote_atomic,
                            core_refs["avocet_promote_list"],
                            ptr_ty,
                        );
                    }
                    MirInst::Eval {
                        rvalue: MirRvalue::NumericConvert { target, operand },
                        ..
                    } => {
                        let (v, from) = eval_op(
                            &mut builder,
                            operand,
                            &mut local_strings,
                            &local_vars,
                            &temp_vars,
                        )?;
                        let trap_operand = narrow_checks
                            .get(&(inst as *const MirInst))
                            .map(|(operand, _, _)| *operand);
                        let _ = emit_native_numeric_cast(
                            &mut builder,
                            rt.trap,
                            ret_clif_ty,
                            v,
                            &from,
                            target,
                            trap_operand,
                        );
                    }
                    MirInst::Eval {
                        rvalue: MirRvalue::Call { callee, args },
                        span,
                    } => {
                        if let Some(&(state, resume)) = resume_sites.get(&(inst as *const MirInst))
                        {
                            let frame = frame.expect("a resume site has a frame");
                            let (delay, _) = eval_op(
                                &mut builder,
                                &args[0].operand,
                                &mut local_strings,
                                &local_vars,
                                &temp_vars,
                            )?;
                            for &(var, _, offset) in &frame_vars {
                                let value = builder.use_var(var);
                                builder.ins().store(MemFlags::new(), value, frame, offset);
                            }
                            let state = builder.ins().iconst(types::I64, state);
                            builder
                                .ins()
                                .store(MemFlags::new(), state, frame, frame_layout.state);
                            let suspend = builder.create_block();
                            let positive =
                                builder.ins().icmp_imm(IntCC::SignedGreaterThan, delay, 0);
                            builder.ins().brif(positive, suspend, &[], resume, &[]);
                            builder.switch_to_block(suspend);
                            builder.ins().return_(&[delay]);
                            builder.switch_to_block(resume);
                            reload_frame(&mut builder, frame);
                            continue;
                        }
                        let (callee, args) =
                            jit_ownership::native_call_parts(cfg, meta, callee, args);
                        if let Some(receiver) = jit_cow::updated_receiver(
                            &callee,
                            |p| jit_ownership::cfg_place_ty(cfg, meta, p),
                            &args,
                        ) {
                            for step in jit_cow::place_path(receiver) {
                                emit_make_unique(
                                    &mut builder,
                                    step,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                            }
                        }
                        let mut values = Vec::with_capacity(args.len());
                        for arg in &args {
                            values.push(eval_op(
                                &mut builder,
                                &arg.operand,
                                &mut local_strings,
                                &local_vars,
                                &temp_vars,
                            )?);
                        }
                        // C writes a `mut` list in place; it is not passed by address.
                        let spills = if c_refs.contains_key(callee.as_str()) {
                            Vec::new()
                        } else {
                            let addresses = mut_arg_addresses(
                                &mut builder,
                                &args,
                                &mut local_strings,
                                &local_vars,
                                &temp_vars,
                            )?;
                            spill_mut_args(
                                &mut builder,
                                &args,
                                &mut values,
                                &addresses,
                                &local_vars,
                                &temp_vars,
                                &addr_of_slots,
                                ptr_ty,
                            )?
                        };
                        emit_call(
                            &mut builder,
                            traps,
                            &mut local_strings,
                            &callee,
                            &values,
                            &Ty::Unit,
                            *span,
                        )?;
                        reload_mut_args(&mut builder, &spills);
                    }
                    MirInst::Assign {
                        place,
                        rvalue,
                        span,
                    } => {
                        let val = match rvalue {
                            MirRvalue::Use(MirOperand::ConstNone) => {
                                let dest_ty = jit_ownership::cfg_place_ty(cfg, meta, place)
                                    .ok_or("untyped none destination")?;
                                zero_value(&mut builder, clif_val_ty(&dest_ty))
                            }
                            MirRvalue::Use(MirOperand::EnumVariant { name, .. }) => {
                                let (enum_name, variant) = name
                                    .rsplit_once('.')
                                    .ok_or_else(|| format!("malformed enum variant '{name}'"))?;
                                let (tag, _) = meta
                                    .enum_variant_tag(None, enum_name, variant)
                                    .ok_or_else(|| format!("unknown enum variant '{name}'"))?;
                                let tag = builder.ins().iconst(types::I64, tag);
                                let arity = builder.ins().iconst(types::I64, 0);
                                let call = builder.ins().call(rt.tagged_alloc, &[tag, arity]);
                                builder.inst_results(call)[0]
                            }
                            MirRvalue::Use(op) => {
                                eval_op(
                                    &mut builder,
                                    op,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?
                                .0
                            }
                            // `Some`/`Ok`/`Err` own their argument (Perceus passes it owned).
                            MirRvalue::Call { callee, args }
                                if matches!(callee.as_str(), "Some" | "Ok" | "Err") =>
                            {
                                let (value, _) = eval_op(
                                    &mut builder,
                                    &args[0].operand,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let dest_ty = match place {
                                    MirPlace::Local { id, .. } => Some(&local_vars[&id.0].2),
                                    MirPlace::Temp(id) => Some(&temp_vars[&id.0].2),
                                    _ => None,
                                };
                                if dest_ty.is_some_and(jit_ffi::is_niche_optional) {
                                    value
                                } else {
                                    let tag = i64::from(callee != "Ok");
                                    let box_size = dest_ty
                                        .and_then(|ty| jit_ownership::tagged_box_size(meta, ty))
                                        .unwrap_or(16);
                                    emit_tagged_box_new(&mut builder, &rt, box_size, tag, value)
                                }
                            }
                            // Enum constructors borrow their arguments, so heap payloads are
                            // duplicated into the new box.
                            MirRvalue::Call { callee, args }
                                if callee.rsplit_once('.').is_some_and(|(enum_name, _)| {
                                    meta.enum_by_name.contains_key(enum_name)
                                }) =>
                            {
                                let (enum_name, variant) =
                                    callee.rsplit_once('.').unwrap_or_default();
                                let (tag, _) = meta
                                    .enum_variant_tag(None, enum_name, variant)
                                    .ok_or_else(|| format!("unknown enum variant '{callee}'"))?;
                                // A generic enum takes its payload types from the instance.
                                let layout = jit_ownership::cfg_place_ty(cfg, meta, place)
                                    .and_then(|ty| meta.variant_box(&ty, tag as usize))
                                    .filter(|layout| layout.fields.len() == args.len())
                                    .ok_or_else(|| format!("no box layout for '{callee}'"))?;
                                let mut payloads = Vec::with_capacity(args.len());
                                for arg in args {
                                    let (value, ty) = eval_op(
                                        &mut builder,
                                        &arg.operand,
                                        &mut local_strings,
                                        &local_vars,
                                        &temp_vars,
                                    )?;
                                    if avocet_mir::needs_rc(&ty) {
                                        builder.ins().call(rt.dup, &[value]);
                                    }
                                    payloads.push(value);
                                }
                                emit_enum_box_new(&mut builder, &rt, &layout, tag, &payloads)
                            }
                            // Perceus hands the box to an `UnwrapTry` with a heap destination:
                            // keep the payload alive and release the box.
                            MirRvalue::UnwrapTry(op) => {
                                let (boxed, box_ty) = eval_op(
                                    &mut builder,
                                    op,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let payload_ty = match &box_ty {
                                    Ty::Optional(inner) => inner.as_ref().clone(),
                                    Ty::Result { ok, .. } => ok.as_ref().clone(),
                                    other => return Err(format!("cannot unwrap {other}")),
                                };
                                if jit_ffi::is_niche_optional(&box_ty) {
                                    boxed
                                } else {
                                    let payload = builder.ins().load(
                                        clif_val_ty(&payload_ty),
                                        MemFlags::new(),
                                        boxed,
                                        8,
                                    );
                                    if avocet_mir::needs_rc(&payload_ty) {
                                        builder.ins().call(rt.dup, &[payload]);
                                        emit_value_drop(&mut builder, boxed, &box_ty);
                                    }
                                    payload
                                }
                            }
                            MirRvalue::VariantTag(op) => {
                                let (boxed, _) = eval_op(
                                    &mut builder,
                                    op,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                builder.ins().load(types::I64, MemFlags::new(), boxed, 0)
                            }
                            MirRvalue::VariantField {
                                operand,
                                variant,
                                index,
                            } => {
                                let (boxed, boxed_ty) = eval_op(
                                    &mut builder,
                                    operand,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let dest_ty = match place {
                                    MirPlace::Local { id, .. } => local_vars[&id.0].1,
                                    MirPlace::Temp(id) => temp_vars[&id.0].1,
                                    _ => clif_val_ty(&cfg.return_type),
                                };
                                if jit_ffi::is_niche_optional(&boxed_ty) {
                                    boxed
                                } else {
                                    let offset = meta
                                        .plan_release(&boxed_ty)
                                        .ok()
                                        .and_then(|plan| plan.payload_offset(*variant, *index))
                                        .ok_or_else(|| {
                                            format!("no payload layout for {boxed_ty}")
                                        })?;
                                    builder.ins().load(
                                        dest_ty,
                                        MemFlags::new(),
                                        boxed,
                                        offset as i32,
                                    )
                                }
                            }
                            // Optional `?` returns `none` in the caller's return representation;
                            // its source payload may have a different width. Result errors keep
                            // their existing boxed representation when the source and return box
                            // sizes match, and re-box when propagating across 16B <-> 24B sizes.
                            MirRvalue::PropagateTry(op) => {
                                let (value, source_ty) = eval_op(
                                    &mut builder,
                                    op,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                if matches!(source_ty, Ty::Optional(_)) {
                                    zero_value(&mut builder, clif_val_ty(&cfg.return_type))
                                } else if let (
                                    Ty::Result { err, .. },
                                    Some(src_size),
                                    Some(dst_size),
                                ) = (
                                    &source_ty,
                                    jit_ownership::tagged_box_size(meta, &source_ty),
                                    jit_ownership::tagged_box_size(meta, &cfg.return_type),
                                ) && src_size != dst_size
                                {
                                    let err_payload = builder.ins().load(
                                        clif_val_ty(err),
                                        MemFlags::new(),
                                        value,
                                        8,
                                    );
                                    if avocet_mir::needs_rc(err) {
                                        builder.ins().call(rt.dup, &[err_payload]);
                                    }
                                    emit_value_drop(&mut builder, value, &source_ty);
                                    emit_tagged_box_new(&mut builder, &rt, dst_size, 1, err_payload)
                                } else {
                                    value
                                }
                            }
                            MirRvalue::Unary { op, operand } => {
                                let (value, operand_ty) = eval_op(
                                    &mut builder,
                                    operand,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                match op {
                                    UnaryOp::Neg
                                        if builder.func.dfg.value_type(value).is_float() =>
                                    {
                                        builder.ins().fneg(value)
                                    }
                                    UnaryOp::Neg => {
                                        if let Some(&check) =
                                            arithmetic_checks.get(&(inst as *const MirInst))
                                        {
                                            let zero = builder.ins().iconst(types::I64, 0);
                                            emit_checked_integer_binop(
                                                &mut builder,
                                                rt.trap,
                                                rt.riscv64,
                                                ret_clif_ty,
                                                BinaryOp::Sub,
                                                zero,
                                                value,
                                                operand_ty == Ty::U64,
                                                Some(check),
                                                None,
                                            )
                                        } else {
                                            builder.ins().ineg(value)
                                        }
                                    }
                                    UnaryOp::Not => builder.ins().bxor_imm(value, 1),
                                    UnaryOp::BitNot => {
                                        emit_bit_not(&mut builder, value, &operand_ty)
                                    }
                                    UnaryOp::Await if polling => value,
                                    UnaryOp::Await => {
                                        return Err("'await' in native CFG".to_string());
                                    }
                                }
                            }
                            MirRvalue::FloatUnary { op, operand } => {
                                let (value, _) = eval_op(
                                    &mut builder,
                                    operand,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                match op {
                                    FloatUnaryOp::Abs => builder.ins().fabs(value),
                                    FloatUnaryOp::Sqrt => builder.ins().sqrt(value),
                                }
                            }
                            MirRvalue::FloatMinMax {
                                is_max,
                                left,
                                right,
                            } => {
                                let (lhs, _) = eval_op(
                                    &mut builder,
                                    left,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let (rhs, _) = eval_op(
                                    &mut builder,
                                    right,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                if *is_max {
                                    builder.ins().fmax(lhs, rhs)
                                } else {
                                    builder.ins().fmin(lhs, rhs)
                                }
                            }
                            MirRvalue::Binary {
                                op: BinaryOp::Coalesce,
                                left,
                                right,
                            } => {
                                let (boxed, box_ty) = eval_op(
                                    &mut builder,
                                    left,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let (fallback, fallback_ty) = eval_op(
                                    &mut builder,
                                    right,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let present = if matches!(box_ty, Ty::Result { .. }) {
                                    let tag =
                                        builder.ins().load(types::I64, MemFlags::new(), boxed, 0);
                                    builder.ins().icmp_imm(IntCC::Equal, tag, 0)
                                } else {
                                    builder.ins().icmp_imm(IntCC::NotEqual, boxed, 0)
                                };
                                let clif_ty = clif_val_ty(&fallback_ty);
                                let some_bb = builder.create_block();
                                let merge_bb = builder.create_block();
                                builder.append_block_param(merge_bb, clif_ty);
                                builder
                                    .ins()
                                    .brif(present, some_bb, &[], merge_bb, &[fallback]);
                                builder.switch_to_block(some_bb);
                                let payload = if jit_ffi::is_niche_optional(&box_ty) {
                                    boxed
                                } else {
                                    builder.ins().load(clif_ty, MemFlags::new(), boxed, 8)
                                };
                                builder.ins().jump(merge_bb, &[payload]);
                                builder.switch_to_block(merge_bb);
                                let result = builder.block_params(merge_bb)[0];
                                // Both operands are borrowed; the destination owns its value.
                                if avocet_mir::needs_rc(&fallback_ty) {
                                    builder.ins().call(rt.dup, &[result]);
                                }
                                result
                            }
                            MirRvalue::Binary {
                                op: op @ (BinaryOp::And | BinaryOp::Or),
                                left,
                                right,
                            } => {
                                let (lv, _) = eval_op(
                                    &mut builder,
                                    left,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let (rv, _) = eval_op(
                                    &mut builder,
                                    right,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                if *op == BinaryOp::And {
                                    builder.ins().band(lv, rv)
                                } else {
                                    builder.ins().bor(lv, rv)
                                }
                            }
                            MirRvalue::Call { callee, args }
                                if jit_ownership::pool_ctor(callee).is_some() =>
                            {
                                let dest_ty = match place {
                                    MirPlace::Local { id, .. } => local_vars[&id.0].2.clone(),
                                    MirPlace::Temp(id) => temp_vars[&id.0].2.clone(),
                                    _ => cfg.return_type.clone(),
                                };
                                let elem = jit_ownership::pool_elem(&dest_ty)
                                    .ok_or("Pool constructor outside a Pool binding")?;
                                // A negative capacity request is treated as "no pre-allocation".
                                let cap = match args.first() {
                                    Some(arg) => {
                                        let (v, _) = eval_op(
                                            &mut builder,
                                            &arg.operand,
                                            &mut local_strings,
                                            &local_vars,
                                            &temp_vars,
                                        )?;
                                        let zero = builder.ins().iconst(types::I64, 0);
                                        let neg =
                                            builder.ins().icmp(IntCC::SignedLessThan, v, zero);
                                        builder.ins().select(neg, zero, v)
                                    }
                                    None => builder.ins().iconst(types::I64, 0),
                                };
                                let (descriptor, _) = map_descriptors
                                    .get_or_define(module, rt_funcs, meta, &elem, ptr_ty)?;
                                let descriptor =
                                    module.declare_data_in_func(descriptor, builder.func);
                                let descriptor = builder.ins().symbol_value(ptr_ty, descriptor);
                                let pool_slot = builder.create_sized_stack_slot(
                                    StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3),
                                );
                                let pool_out = builder.ins().stack_addr(ptr_ty, pool_slot, 0);
                                let call = builder.ins().call(
                                    core_refs["avocet_arena_new_v1"],
                                    &[cap, descriptor, pool_out],
                                );
                                let status = builder.inst_results(call)[0];
                                let (op_name, op_code) = if callee.ends_with(".with_capacity") {
                                    ("Pool.with_capacity", 3)
                                } else {
                                    ("Pool.new", 2)
                                };
                                let trap_id = traps.register_pool_identity_exhausted(
                                    *span,
                                    "pool_identity_exhausted",
                                    op_name,
                                );
                                let operand = if is_aot_src {
                                    traps.aot_operand(trap_id)
                                } else {
                                    i64::from(trap_id)
                                };
                                emit_pool_status_check(
                                    &mut builder,
                                    rt.record_pool_exhaustion_context,
                                    rt.trap,
                                    ret_clif_ty,
                                    status,
                                    2,
                                    op_code,
                                    operand,
                                );
                                builder.ins().stack_load(ptr_ty, pool_slot, 0)
                            }
                            MirRvalue::NumericConvert { target, operand } => {
                                let (v, from) = eval_op(
                                    &mut builder,
                                    operand,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let trap_operand = narrow_checks
                                    .get(&(inst as *const MirInst))
                                    .map(|(operand, _, _)| *operand);
                                emit_native_numeric_cast(
                                    &mut builder,
                                    rt.trap,
                                    ret_clif_ty,
                                    v,
                                    &from,
                                    target,
                                    trap_operand,
                                )
                            }
                            MirRvalue::Lambda { .. } => {
                                if let MirPlace::Temp(tid) = place
                                    && let Some(&lambda) = par_lambdas_by_span.get(span)
                                {
                                    par_lambda_temps.insert(tid.0, lambda);
                                }
                                builder.ins().iconst(types::I64, 0)
                            }
                            MirRvalue::OldSnapshot(_) => {
                                let dest_ty = jit_ownership::cfg_place_ty(cfg, meta, place)
                                    .unwrap_or(Ty::I64);
                                zero_value(&mut builder, clif_val_ty(&dest_ty))
                            }
                            MirRvalue::Call { callee, args }
                                if matches!(
                                    callee.as_str(),
                                    "std.par.map" | "std.par.zip_map" | "std.par.reduce"
                                ) =>
                            {
                                let par_name = callee.strip_prefix("std.par.").unwrap();
                                let kernel_idx = if par_name == "map" { 1 } else { 2 };
                                let Some(MirOperand::Place(MirPlace::Temp(tid))) =
                                    args.get(kernel_idx).map(|a| &a.operand)
                                else {
                                    return Err("std.par requires an inline lambda temp".into());
                                };
                                let lambda = *par_lambda_temps
                                    .get(&tid.0)
                                    .ok_or("missing inline std.par lambda body")?;
                                let mut values = Vec::with_capacity(args.len());
                                for (idx, arg) in args.iter().enumerate() {
                                    if idx == kernel_idx {
                                        values
                                            .push((builder.ins().iconst(types::I64, 0), Ty::Unit));
                                    } else {
                                        values.push(eval_op(
                                            &mut builder,
                                            &arg.operand,
                                            &mut local_strings,
                                            &local_vars,
                                            &temp_vars,
                                        )?);
                                    }
                                }
                                if par_name == "zip_map"
                                    && let MirPlace::Temp(dst_tid) = place
                                    && fused_dot_temps.contains(&dst_tid.0)
                                {
                                    fused_dot_inputs = Some((values[0].0, values[1].0));
                                    builder.ins().iconst(types::I64, 0)
                                } else if par_name == "reduce"
                                    && let MirOperand::Place(MirPlace::Temp(z_tid)) =
                                        &args[0].operand
                                    && fused_dot_temps.contains(&z_tid.0)
                                {
                                    let (a_ptr, b_ptr) = fused_dot_inputs
                                        .take()
                                        .ok_or("fused std.par.reduce without its zip_map")?;
                                    let call = builder
                                        .ins()
                                        .call(rt.par_dot_f64, &[a_ptr, b_ptr, values[1].0]);
                                    let dot = builder.inst_results(call)[0];
                                    for (value, ty) in fused_dot_drops.drain(..) {
                                        emit_value_drop(&mut builder, value, &ty);
                                    }
                                    dot
                                } else {
                                    let result_ty = jit_ownership::cfg_place_ty(cfg, meta, place)
                                        .unwrap_or(Ty::Unit);
                                    let mut read_outer =
                                        |b: &mut FunctionBuilder<'_>, id: usize| {
                                            if local_vars.contains_key(&id) {
                                                Ok(read_local(b, id, &local_vars))
                                            } else {
                                                Err(format!(
                                                    "unknown outer local #{id} in std.par kernel"
                                                ))
                                            }
                                        };
                                    jit_par::emit_std_par_call(
                                        &mut builder,
                                        meta,
                                        &rt,
                                        ptr_ty,
                                        par_name,
                                        &values,
                                        lambda,
                                        &result_ty,
                                        *span,
                                        ret_clif_ty,
                                        traps,
                                        is_aot_src,
                                        &mut read_outer,
                                    )?
                                }
                            }
                            MirRvalue::Call { callee, args }
                                if callee == "ffi.addr_of"
                                    || callee.starts_with("ffi.addr_of$") =>
                            {
                                let Some(MirOperand::Place(MirPlace::Local { id, .. })) =
                                    args.first().map(|a| &a.operand)
                                else {
                                    return Err("'ffi.addr_of' requires a local variable".into());
                                };
                                builder.ins().stack_addr(ptr_ty, addr_of_slots[&id.0], 0)
                            }
                            MirRvalue::Call { callee, args }
                                if callee == "ffi.read_field"
                                    || callee.starts_with("ffi.read_field$") =>
                            {
                                let (base, _) = eval_op(
                                    &mut builder,
                                    &args[0].operand,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let offset = match args.get(1).map(|a| &a.operand) {
                                    Some(MirOperand::ConstInt(raw)) => {
                                        raw.parse::<i32>().map_err(|e| {
                                            format!("invalid C field offset '{raw}': {e}")
                                        })?
                                    }
                                    _ => {
                                        return Err(
                                            "'ffi.read_field' requires a constant offset".into()
                                        );
                                    }
                                };
                                let field_ty = match callee.strip_prefix("ffi.read_field$") {
                                    Some("i8") => Ty::I8,
                                    Some("u8") => Ty::U8,
                                    Some("i16") => Ty::I16,
                                    Some("u16") => Ty::U16,
                                    Some("i32") => Ty::I32,
                                    Some("u32") => Ty::U32,
                                    Some("bool") => Ty::Bool,
                                    _ => jit_ownership::cfg_place_ty(cfg, meta, place)
                                        .unwrap_or(Ty::I64),
                                };
                                jit_ffi::load_c_field(&mut builder, ptr_ty, base, offset, &field_ty)
                            }
                            MirRvalue::Call { callee, args } => {
                                let (callee, args) =
                                    jit_ownership::native_call_parts(cfg, meta, callee, args);
                                if let Some(receiver) = jit_cow::updated_receiver(
                                    &callee,
                                    |p| jit_ownership::cfg_place_ty(cfg, meta, p),
                                    &args,
                                ) {
                                    for step in jit_cow::place_path(receiver) {
                                        emit_make_unique(
                                            &mut builder,
                                            step,
                                            &mut local_strings,
                                            &local_vars,
                                            &temp_vars,
                                        )?;
                                    }
                                }
                                let mut values = Vec::with_capacity(args.len());
                                for arg in &args {
                                    values.push(eval_op(
                                        &mut builder,
                                        &arg.operand,
                                        &mut local_strings,
                                        &local_vars,
                                        &temp_vars,
                                    )?);
                                }
                                // C writes a `mut` list in place; it is not passed by address.
                                let spills = if c_refs.contains_key(callee.as_str()) {
                                    Vec::new()
                                } else {
                                    let addresses = mut_arg_addresses(
                                        &mut builder,
                                        &args,
                                        &mut local_strings,
                                        &local_vars,
                                        &temp_vars,
                                    )?;
                                    spill_mut_args(
                                        &mut builder,
                                        &args,
                                        &mut values,
                                        &addresses,
                                        &local_vars,
                                        &temp_vars,
                                        &addr_of_slots,
                                        ptr_ty,
                                    )?
                                };
                                let result_ty = jit_ownership::cfg_place_ty(cfg, meta, place)
                                    .unwrap_or(Ty::Unit);
                                let result = if let Some(ty) = callee
                                    .strip_prefix("$numeric_clamp:")
                                    .and_then(Ty::from_primitive_name)
                                {
                                    let [(x, _), (lo, _), (hi, _)] = values.as_slice() else {
                                        return Err("numeric clamp requires three operands".into());
                                    };
                                    emit_checked_clamp(
                                        &mut builder,
                                        rt.record_clamp_context,
                                        rt.trap,
                                        ret_clif_ty,
                                        *x,
                                        *lo,
                                        *hi,
                                        &ty,
                                        args.get(1).zip(args.get(2)).is_some_and(|(lo, hi)| {
                                            clamp_bounds_are_proven_valid(
                                                &ty,
                                                &lo.operand,
                                                &hi.operand,
                                            )
                                        }),
                                        clamp_checks
                                            .get(&(inst as *const MirInst))
                                            .copied()
                                            .unwrap_or(0),
                                    )
                                } else {
                                    emit_call(
                                        &mut builder,
                                        traps,
                                        &mut local_strings,
                                        &callee,
                                        &values,
                                        &result_ty,
                                        *span,
                                    )?
                                };
                                reload_mut_args(&mut builder, &spills);
                                result
                            }
                            MirRvalue::Binary { op, left, right } => {
                                let (lv, lty) = eval_op(
                                    &mut builder,
                                    left,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let (rv, _) = eval_op(
                                    &mut builder,
                                    right,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                                    && let Ty::Map {
                                        value: value_ty, ..
                                    } = &lty
                                {
                                    // DESIGN-FE-003: a structural `Binary` on Maps is left only in
                                    // the Map's generated equality function; every other
                                    // structural comparison is already a call.
                                    let value_ty = value_ty.as_ref().clone();
                                    let value_fn = (!avocet_hir::has_primitive_equality(&value_ty))
                                        .then(|| {
                                            avocet_mir::value_eq_glue::eq_function_name(&value_ty)
                                        });
                                    let refs = MapEqRefs {
                                        map_len: core_refs["avocet_map_len"],
                                        iter_begin: core_refs["avocet_map_iter_begin_v1"],
                                        iter_next: core_refs["avocet_map_iter_next_v1"],
                                        iter_end: core_refs["avocet_map_iter_end_v1"],
                                        lookup: core_refs["avocet_map_lookup_borrowed_v1"],
                                    };
                                    let str_eq = rt.str_eq;
                                    let mut value_eq = |builder: &mut FunctionBuilder<'_>,
                                                        l: Value,
                                                        r: Value|
                                     -> Result<Value, String> {
                                        match &value_fn {
                                            None => Ok(emit_primitive_eq(
                                                builder, str_eq, l, r, &value_ty,
                                            )),
                                            Some(name) => emit_call(
                                                builder,
                                                traps,
                                                &mut local_strings,
                                                name,
                                                &[(l, value_ty.clone()), (r, value_ty.clone())],
                                                &Ty::Bool,
                                                *span,
                                            ),
                                        }
                                    };
                                    let eq = emit_map_eq(
                                        &mut builder,
                                        refs,
                                        lv,
                                        rv,
                                        &value_ty,
                                        &mut value_eq,
                                    )?;
                                    if *op == BinaryOp::Ne {
                                        builder.ins().bxor_imm(eq, 1)
                                    } else {
                                        eq
                                    }
                                } else if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                                    && !avocet_hir::has_primitive_equality(&lty)
                                    && !matches!(
                                        (left, right),
                                        (MirOperand::ConstNone, _) | (_, MirOperand::ConstNone)
                                    )
                                {
                                    // Comparing the words of two boxed values compares their
                                    // addresses, not their contents (RFC-0019).
                                    return Err(format!(
                                        "structural equality of '{lty}' reached native code \
                                         without its generated equality function"
                                    ));
                                } else if lty == Ty::Str {
                                    let function = match op {
                                        BinaryOp::Add => rt.str_concat,
                                        BinaryOp::Eq | BinaryOp::Ne => rt.str_eq,
                                        _ => {
                                            return Err(
                                                "unsupported CFG string operator".to_string()
                                            );
                                        }
                                    };
                                    let call = builder.ins().call(function, &[lv, rv]);
                                    let result = builder.inst_results(call)[0];
                                    if *op == BinaryOp::Ne {
                                        builder.ins().bxor_imm(result, 1)
                                    } else {
                                        result
                                    }
                                } else if lty.is_int()
                                    && matches!(
                                        op,
                                        BinaryOp::Add
                                            | BinaryOp::Sub
                                            | BinaryOp::Mul
                                            | BinaryOp::Div
                                            | BinaryOp::Mod
                                    )
                                {
                                    emit_checked_integer_binop(
                                        &mut builder,
                                        rt.trap,
                                        rt.riscv64,
                                        ret_clif_ty,
                                        *op,
                                        lv,
                                        rv,
                                        lty == Ty::U64,
                                        arithmetic_checks.get(&(inst as *const MirInst)).copied(),
                                        division_checks.get(&(inst as *const MirInst)).copied(),
                                    )
                                } else if lty.is_int()
                                    && matches!(
                                        op,
                                        BinaryOp::BitAnd
                                            | BinaryOp::BitXor
                                            | BinaryOp::BitOr
                                            | BinaryOp::Shl
                                            | BinaryOp::Shr
                                    )
                                {
                                    emit_cfg_bitop(&mut builder, *op, lv, rv, &lty)
                                } else if lty == Ty::U64
                                    && matches!(
                                        op,
                                        BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
                                    )
                                {
                                    let cmp = builder.ins().icmp(unsigned_order(*op), lv, rv);
                                    builder.ins().uextend(types::I64, cmp)
                                } else {
                                    emit_cfg_binop(&mut builder, *op, lv, rv, lty.is_float())?
                                }
                            }
                            MirRvalue::Shift {
                                op,
                                left,
                                right,
                                left_ty,
                                right_ty,
                            } => {
                                let (lv, _) = eval_op(
                                    &mut builder,
                                    left,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let (rv, _) = eval_op(
                                    &mut builder,
                                    right,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                emit_checked_shift(
                                    &mut builder,
                                    rt.record_shift_context,
                                    rt.trap,
                                    ret_clif_ty,
                                    rv,
                                    left_ty,
                                    right_ty,
                                    integer_bit_width(left_ty),
                                    shift_checks
                                        .get(&(inst as *const MirInst))
                                        .copied()
                                        .unwrap_or(0),
                                );
                                emit_cfg_bitop(&mut builder, *op, lv, rv, left_ty)
                            }
                            MirRvalue::StrAppendOwned { left, right } => {
                                let (left, _) = eval_op(
                                    &mut builder,
                                    left,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let (right, _) = eval_op(
                                    &mut builder,
                                    right,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let call = builder.ins().call(rt.str_append_owned, &[left, right]);
                                builder.inst_results(call)[0]
                            }
                            MirRvalue::DropReuse {
                                place: old_p,
                                type_name,
                            } => {
                                let (old_ptr, old_ty) = eval_place(
                                    &mut builder,
                                    old_p,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let heap_fields =
                                    reuse_released_fields(cfg, meta, place, type_name);
                                let token = if is_aot {
                                    // Inline RFC-0001 짠4.1 Perceus uniqueness check:
                                    // `*(old_ptr - 8) == 0` iff `rc == 0 && kind == ThreadLocal && !pinned`.
                                    let fast_bb = builder.create_block();
                                    let slow_bb = builder.create_block();
                                    let merge_bb = builder.create_block();
                                    builder.append_block_param(merge_bb, types::I64);

                                    let hdr = builder.ins().load(
                                        types::I64,
                                        MemFlags::new(),
                                        old_ptr,
                                        -8,
                                    );
                                    let zero = builder.ins().iconst(types::I64, 0);
                                    let is_unique = builder.ins().icmp(IntCC::Equal, hdr, zero);
                                    builder.ins().brif(is_unique, fast_bb, &[], slow_bb, &[]);

                                    builder.switch_to_block(fast_bb);
                                    builder.ins().jump(merge_bb, &[old_ptr]);

                                    builder.switch_to_block(slow_bb);
                                    let slow_tok =
                                        emit_drop_reuse(&mut builder, &rt, meta, old_ptr, &old_ty)?;
                                    builder.ins().jump(merge_bb, &[slow_tok]);

                                    builder.switch_to_block(merge_bb);
                                    builder.block_params(merge_bb)[0]
                                } else {
                                    emit_drop_reuse(&mut builder, &rt, meta, old_ptr, &old_ty)?
                                };
                                if !heap_fields.is_empty() {
                                    let release_bb = builder.create_block();
                                    let done_bb = builder.create_block();
                                    builder.ins().brif(token, release_bb, &[], done_bb, &[]);
                                    builder.switch_to_block(release_bb);
                                    for (index, ty) in &heap_fields {
                                        let offset = meta.record_offset(&old_ty, *index)?;
                                        let child = builder.ins().load(
                                            ptr_ty,
                                            MemFlags::new(),
                                            token,
                                            offset,
                                        );
                                        emit_value_drop(&mut builder, child, ty);
                                    }
                                    builder.ins().jump(done_bb, &[]);
                                    builder.switch_to_block(done_bb);
                                }
                                token
                            }
                            // A struct variant owns its field values, stored in declaration
                            // order after the tag like a tuple variant's payload.
                            MirRvalue::StructInit {
                                type_name, fields, ..
                            } if jit_ownership::struct_variant(meta, type_name).is_some() => {
                                let (tag, _, slots) =
                                    jit_ownership::struct_variant(meta, type_name)
                                        .ok_or("unknown struct variant")?;
                                let layout = jit_ownership::cfg_place_ty(cfg, meta, place)
                                    .and_then(|ty| meta.variant_box(&ty, tag as usize))
                                    .ok_or_else(|| format!("no box layout for '{type_name}'"))?;
                                let mut payloads = Vec::with_capacity(slots.len());
                                for slot in slots {
                                    let (_, op) = fields
                                        .iter()
                                        .find(|(field, _)| *field == slot.name)
                                        .ok_or_else(|| {
                                            format!("missing field '{type_name}.{}'", slot.name)
                                        })?;
                                    let (value, _) = eval_op(
                                        &mut builder,
                                        op,
                                        &mut local_strings,
                                        &local_vars,
                                        &temp_vars,
                                    )?;
                                    payloads.push(value);
                                }
                                emit_enum_box_new(&mut builder, &rt, &layout, tag, &payloads)
                            }
                            MirRvalue::StructInit {
                                type_name, fields, ..
                            }
                            | MirRvalue::StackStructInit {
                                type_name, fields, ..
                            } => {
                                let record_ty = jit_ownership::cfg_place_ty(cfg, meta, place)
                                    .unwrap_or_else(|| Ty::Named {
                                        name: type_name.clone(),
                                        args: Vec::new(),
                                    });
                                let sz = meta.record_size(&record_ty)?;
                                let ptr = if matches!(rvalue, MirRvalue::StackStructInit { .. }) {
                                    stack_object(&mut builder, ptr_ty, sz)
                                } else {
                                    let sz_v = builder.ins().iconst(types::I64, sz as i64);
                                    let al_v = builder.ins().iconst(types::I64, 8);
                                    let call = builder.ins().call(rt.alloc, &[sz_v, al_v]);
                                    builder.inst_results(call)[0]
                                };
                                for (fname, fop) in fields {
                                    let fval = if matches!(fop, MirOperand::ConstNone) {
                                        let (_, field_ty) =
                                            meta.record_slot(&record_ty, fname).ok_or_else(
                                                || format!("unknown field '{type_name}.{fname}'"),
                                            )?;
                                        zero_value(&mut builder, clif_val_ty(&field_ty))
                                    } else {
                                        eval_op(
                                            &mut builder,
                                            fop,
                                            &mut local_strings,
                                            &local_vars,
                                            &temp_vars,
                                        )?
                                        .0
                                    };
                                    let (offset, field_ty) =
                                        meta.record_slot(&record_ty, fname).ok_or_else(|| {
                                            format!("no layout for field '{type_name}.{fname}'")
                                        })?;
                                    store_layout_value(
                                        &mut builder,
                                        fval,
                                        ptr,
                                        offset as i32,
                                        &field_ty,
                                    );
                                }
                                ptr
                            }
                            MirRvalue::TupleInit(items) => {
                                let tuple_ty = jit_ownership::cfg_place_ty(cfg, meta, place)
                                    .ok_or("untyped tuple")?;
                                let elem_tys = match &tuple_ty {
                                    Ty::Tuple(elems) => elems.clone(),
                                    _ => return Err("invalid tuple type".into()),
                                };
                                let tuple_size = meta.record_size(&tuple_ty)?;
                                let sz_v = builder.ins().iconst(types::I64, tuple_size as i64);
                                let al_v = builder.ins().iconst(types::I64, 8);
                                let call = builder.ins().call(rt.alloc, &[sz_v, al_v]);
                                let ptr = builder.inst_results(call)[0];
                                for (i, operand) in items.iter().enumerate() {
                                    let (value, _) = eval_op(
                                        &mut builder,
                                        operand,
                                        &mut local_strings,
                                        &local_vars,
                                        &temp_vars,
                                    )?;
                                    let offset = meta.record_offset(&tuple_ty, i)?;
                                    let elem_ty = elem_tys.get(i).unwrap_or(&Ty::I64);
                                    store_layout_value(&mut builder, value, ptr, offset, elem_ty);
                                }
                                ptr
                            }
                            MirRvalue::MapInit(entries) => {
                                let Ty::Map { key, value } =
                                    jit_ownership::cfg_place_ty(cfg, meta, place)
                                        .ok_or("untyped map")?
                                else {
                                    return Err("invalid map type".into());
                                };
                                let key = jit_values::map_key_kind(&key)
                                    .ok_or("unsupported map key type")?;
                                let key_kind = builder.ins().iconst(types::I32, key as i64);
                                let (desc_data_id, _plan) = map_descriptors
                                    .get_or_define(module, rt_funcs, meta, &value, ptr_ty)?;
                                let desc_gv =
                                    module.declare_data_in_func(desc_data_id, builder.func);
                                let descriptor = builder.ins().symbol_value(ptr_ty, desc_gv);
                                let map_slot = builder.create_sized_stack_slot(StackSlotData::new(
                                    StackSlotKind::ExplicitSlot,
                                    8,
                                    3,
                                ));
                                let map_out = builder.ins().stack_addr(ptr_ty, map_slot, 0);
                                let null_map = builder.ins().iconst(ptr_ty, 0);
                                builder.ins().stack_store(null_map, map_slot, 0);
                                let new_call = builder.ins().call(
                                    core_refs["avocet_map_new_v1"],
                                    &[key_kind, descriptor, map_out],
                                );
                                let new_status = builder.inst_results(new_call)[0];
                                let new_ok = builder.ins().icmp_imm(IntCC::Equal, new_status, 0);
                                let map_created = builder.create_block();
                                let new_failed = builder.create_block();
                                builder
                                    .ins()
                                    .brif(new_ok, map_created, &[], new_failed, &[]);
                                builder.switch_to_block(new_failed);
                                let trap_id = builder.ins().iconst(
                                    types::I64,
                                    avocet_rt::aot::AotTrapKind::Invariant.with_id(0),
                                );
                                builder.ins().call(rt.trap, &[trap_id]);
                                builder.ins().jump(map_created, &[]);
                                builder.switch_to_block(map_created);
                                let map = builder.ins().stack_load(ptr_ty, map_slot, 0);
                                for (key, entry) in entries {
                                    let (key, _) = eval_op(
                                        &mut builder,
                                        key,
                                        &mut local_strings,
                                        &local_vars,
                                        &temp_vars,
                                    )?;
                                    let word = if matches!(entry, MirOperand::ConstNone) {
                                        zero_value(&mut builder, clif_val_ty(&value))
                                    } else {
                                        eval_op(
                                            &mut builder,
                                            entry,
                                            &mut local_strings,
                                            &local_vars,
                                            &temp_vars,
                                        )?
                                        .0
                                    };
                                    emit_map_insert_owned(
                                        &mut builder,
                                        &rt,
                                        &core_refs,
                                        meta,
                                        map,
                                        key,
                                        word,
                                        &value,
                                        ptr_ty,
                                    )?;
                                }
                                map
                            }
                            MirRvalue::ListInit(items) | MirRvalue::StackListInit(items) => {
                                let len = builder.ins().iconst(types::I64, items.len() as i64);
                                let list_ty = jit_ownership::cfg_place_ty(cfg, meta, place)
                                    .ok_or("untyped list")?;
                                let Ty::List(elem_ty) = list_ty else {
                                    return Err("invalid list type".into());
                                };
                                let stride = list_element_stride(&elem_ty, meta.structs);
                                let stride_v = builder.ins().iconst(types::I64, stride as i64);
                                // `StackListInit` is stack-backed for every inline element
                                // layout. Falling back to a heap list for a multiword stride
                                // would violate MIR's stack lifetime and omit its Perceus drop.
                                let stack = matches!(rvalue, MirRvalue::StackListInit(_));
                                let (list, data) = if stack {
                                    let data_offset = 40;
                                    let list = stack_object(
                                        &mut builder,
                                        ptr_ty,
                                        data_offset + items.len() * stride,
                                    );
                                    let data = builder.ins().iadd_imm(list, data_offset as i64);
                                    let zero = builder.ins().iconst(types::I64, 0);
                                    for (offset, value) in
                                        [(0, len), (8, len), (16, data), (24, zero), (32, stride_v)]
                                    {
                                        builder.ins().store(MemFlags::new(), value, list, offset);
                                    }
                                    (list, data)
                                } else {
                                    let call = builder
                                        .ins()
                                        .call(rt.par_alloc_list_layout, &[len, stride_v]);
                                    let list = builder.inst_results(call)[0];
                                    let data =
                                        builder.ins().load(ptr_ty, MemFlags::new(), list, 16);
                                    (list, data)
                                };
                                for (i, operand) in items.iter().enumerate() {
                                    let value = if matches!(operand, MirOperand::ConstNone) {
                                        zero_value(&mut builder, clif_val_ty(&elem_ty))
                                    } else {
                                        eval_op(
                                            &mut builder,
                                            operand,
                                            &mut local_strings,
                                            &local_vars,
                                            &temp_vars,
                                        )?
                                        .0
                                    };
                                    let value = if builder.func.dfg.value_type(value) == types::F32
                                    {
                                        float_to_word(&mut builder, value)
                                    } else {
                                        value
                                    };
                                    if stride < 8 {
                                        let addr =
                                            builder.ins().iadd_imm(data, (i * stride) as i64);
                                        store_elem_word(&mut builder, value, addr, stride);
                                    } else {
                                        builder.ins().store(
                                            MemFlags::new(),
                                            value,
                                            data,
                                            (i * stride) as i32,
                                        );
                                    }
                                }
                                list
                            }
                            MirRvalue::StringInterp {
                                parts,
                                has_format_spec: false,
                            } => {
                                let mut result = builder.ins().iconst(ptr_ty, 0);
                                for part in parts {
                                    let (value, ty) = eval_op(
                                        &mut builder,
                                        part,
                                        &mut local_strings,
                                        &local_vars,
                                        &temp_vars,
                                    )?;
                                    // The tree translator formats an `f32` through its `f64` value.
                                    let value = if ty == Ty::F32 {
                                        builder.ins().fpromote(types::F64, value)
                                    } else {
                                        value
                                    };
                                    // A sized integer element (`bytes[0]` of a `[u8]`) prints as its i64 value.
                                    let value = if ty.is_int()
                                        && ty != Ty::U64
                                        && builder.func.dfg.value_type(value) != types::I64
                                    {
                                        if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32) {
                                            builder.ins().sextend(types::I64, value)
                                        } else {
                                            builder.ins().uextend(types::I64, value)
                                        }
                                    } else {
                                        value
                                    };
                                    let conversion = match ty {
                                        Ty::Str => None,
                                        ty if ty.is_int() && ty != Ty::U64 => Some(rt.str_from_i64),
                                        Ty::F64 | Ty::F32 => Some(rt.str_from_f64),
                                        Ty::Bool => Some(rt.str_from_bool),
                                        _ => {
                                            return Err(
                                                "unsupported CFG interpolation type".to_string()
                                            );
                                        }
                                    };
                                    let text = if let Some(conversion) = conversion {
                                        let call = builder.ins().call(conversion, &[value]);
                                        builder.inst_results(call)[0]
                                    } else {
                                        value
                                    };
                                    let call = builder.ins().call(rt.str_concat, &[result, text]);
                                    let next = builder.inst_results(call)[0];
                                    builder.ins().call(rt.str_drop, &[result]);
                                    if conversion.is_some() {
                                        builder.ins().call(rt.str_drop, &[text]);
                                    }
                                    result = next;
                                }
                                result
                            }
                            MirRvalue::AllocAt {
                                token,
                                type_name,
                                fields,
                                ..
                            } => {
                                let record_ty = jit_ownership::cfg_place_ty(cfg, meta, place)
                                    .unwrap_or_else(|| Ty::Named {
                                        name: type_name.clone(),
                                        args: Vec::new(),
                                    });
                                let ptr = match token {
                                    Some(tok_op) if is_aot => {
                                        // On `fbip.fast` in AOT mode, `tok_op` is already verified
                                        // non-null and unique ??reuse memory in-place with 0 calls!
                                        eval_op(
                                            &mut builder,
                                            tok_op,
                                            &mut local_strings,
                                            &local_vars,
                                            &temp_vars,
                                        )?
                                        .0
                                    }
                                    Some(tok_op) => {
                                        let tok_v = eval_op(
                                            &mut builder,
                                            tok_op,
                                            &mut local_strings,
                                            &local_vars,
                                            &temp_vars,
                                        )?
                                        .0;
                                        let sz = meta.record_size(&record_ty)? as i64;
                                        let sz_v = builder.ins().iconst(types::I64, sz);
                                        let al_v = builder.ins().iconst(types::I64, 8);
                                        let call =
                                            builder.ins().call(rt.alloc_at, &[tok_v, sz_v, al_v]);
                                        builder.inst_results(call)[0]
                                    }
                                    None => {
                                        let tok_v = builder.ins().iconst(types::I64, 0);
                                        let sz = meta.record_size(&record_ty)? as i64;
                                        let sz_v = builder.ins().iconst(types::I64, sz);
                                        let al_v = builder.ins().iconst(types::I64, 8);
                                        let call =
                                            builder.ins().call(rt.alloc_at, &[tok_v, sz_v, al_v]);
                                        builder.inst_results(call)[0]
                                    }
                                };
                                // In `fbip.fast`, `fields` contains ONLY changed fields (preserved
                                // fields stay untouched in-place!). In `fbip.cow`, `fields` has all fields.
                                // Every operand is read before any store: on `fbip.fast` an operand
                                // may read a field of the record being overwritten.
                                let mut values = Vec::with_capacity(fields.len());
                                for (fname, fop) in fields {
                                    let fval = if matches!(fop, MirOperand::ConstNone) {
                                        let (_, field_ty) =
                                            meta.record_slot(&record_ty, fname).ok_or_else(
                                                || format!("unknown field '{type_name}.{fname}'"),
                                            )?;
                                        zero_value(&mut builder, clif_val_ty(&field_ty))
                                    } else {
                                        eval_op(
                                            &mut builder,
                                            fop,
                                            &mut local_strings,
                                            &local_vars,
                                            &temp_vars,
                                        )?
                                        .0
                                    };
                                    values.push((fname, fval));
                                }
                                for (fname, fval) in values {
                                    let (offset, field_ty) =
                                        meta.record_slot(&record_ty, fname).ok_or_else(|| {
                                            format!("no layout for field '{type_name}.{fname}'")
                                        })?;
                                    store_layout_value(
                                        &mut builder,
                                        fval,
                                        ptr,
                                        offset as i32,
                                        &field_ty,
                                    );
                                }
                                ptr
                            }
                            other => return Err(format!("unsupported FBIP CFG rvalue: {other}")),
                        };

                        match place {
                            MirPlace::Local { id, .. } => {
                                let displaced = mut_heap_param_ids.contains(&id.0).then(|| {
                                    (
                                        read_local(&mut builder, id.0, &local_vars),
                                        local_vars[&id.0].2.clone(),
                                    )
                                });
                                write_local(&mut builder, id.0, val, &local_vars);
                                if let Some((old, ty)) = displaced {
                                    emit_value_drop(&mut builder, old, &ty);
                                }
                            }
                            MirPlace::Temp(tid) => {
                                builder.def_var(temp_vars[&tid.0].0, val);
                            }
                            MirPlace::ReturnSlot => {
                                builder.def_var(ret_var, val);
                            }
                            // A field of a heap record (see `cfg_body_supported`): a heap field
                            // takes the owned value and releases the one it displaces.
                            MirPlace::Field { base, field } => {
                                let (base_ptr, base_ty) = eval_place(
                                    &mut builder,
                                    base,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let (field_offset, field_ty) =
                                    meta.record_slot(&base_ty, field).ok_or_else(|| {
                                        format!("unknown field '{field}' of {base_ty}")
                                    })?;
                                let offset = field_offset as i32;
                                let displaced = avocet_mir::needs_rc(&field_ty).then(|| {
                                    builder
                                        .ins()
                                        .load(ptr_ty, MemFlags::new(), base_ptr, offset)
                                });
                                store_layout_value(&mut builder, val, base_ptr, offset, &field_ty);
                                if let Some(old) = displaced {
                                    emit_value_drop(&mut builder, old, &field_ty);
                                }
                            }
                            // An element of a list (see `cfg_body_supported`).
                            MirPlace::Index { base, index, site } => {
                                let (list, list_ty) = eval_place(
                                    &mut builder,
                                    base,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                let (index, key_ty) = eval_op(
                                    &mut builder,
                                    index,
                                    &mut local_strings,
                                    &local_vars,
                                    &temp_vars,
                                )?;
                                if let Ty::Map { value, .. } = &list_ty {
                                    if key_ty == Ty::Str {
                                        builder.ins().call(rt.dup, &[index]);
                                    }
                                    emit_map_insert_owned(
                                        &mut builder,
                                        &rt,
                                        &core_refs,
                                        meta,
                                        list,
                                        index,
                                        val,
                                        value,
                                        ptr_ty,
                                    )?;
                                    continue;
                                }
                                // Reads and writes share the same unsigned bounds test; a
                                // negative i64 therefore fails before any element access.
                                let call = builder.ins().call(rt.list_len, &[list]);
                                let len = builder.inst_results(call)[0];
                                let valid = builder.ins().icmp(IntCC::UnsignedLessThan, index, len);
                                let pass = builder.create_block();
                                let fail = builder.create_block();
                                builder.set_cold_block(fail);
                                builder.ins().brif(valid, pass, &[], fail, &[]);
                                builder.switch_to_block(fail);
                                let line = builder.ins().iconst(types::I32, i64::from(site.0));
                                let col = builder.ins().iconst(types::I32, i64::from(site.1));
                                builder.ins().call(rt.list_bounds, &[index, len, line, col]);
                                if let Some(id) = bounds_id {
                                    let id = builder.ins().iconst(types::I64, i64::from(id));
                                    builder.ins().call(rt.trap, &[id]);
                                }
                                let zero = zero_value(&mut builder, ret_clif_ty);
                                builder.ins().return_(&[zero]);
                                builder.switch_to_block(pass);
                                match &list_ty {
                                    // The list takes the new element, which Perceus made owned,
                                    // and the displaced one is released.
                                    Ty::List(e) if avocet_mir::needs_rc(e) => {
                                        let call = builder
                                            .ins()
                                            .call(rt.list_replace, &[list, index, val]);
                                        let old = builder.inst_results(call)[0];
                                        emit_value_drop(&mut builder, old, e);
                                    }
                                    Ty::List(e) if e.is_float() => {
                                        let bits = float_to_word(&mut builder, val);
                                        builder.ins().call(rt.list_set, &[list, index, bits]);
                                    }
                                    _ => {
                                        let stride = list_element_stride(
                                            match &list_ty {
                                                Ty::List(elem) => elem,
                                                _ => unreachable!(),
                                            },
                                            meta.structs,
                                        );
                                        if stride > 8 {
                                            let slot = builder.create_sized_stack_slot(
                                                StackSlotData::new(
                                                    StackSlotKind::ExplicitSlot,
                                                    stride as u32,
                                                    3,
                                                ),
                                            );
                                            builder.ins().stack_store(val, slot, 0);
                                            let value_ptr =
                                                builder.ins().stack_addr(ptr_ty, slot, 0);
                                            let size =
                                                builder.ins().iconst(types::I64, stride as i64);
                                            builder.ins().call(
                                                rt.list_set_bytes,
                                                &[list, index, value_ptr, size],
                                            );
                                        } else {
                                            builder.ins().call(rt.list_set, &[list, index, val]);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    other => return Err(format!("unsupported FBIP CFG inst: {other}")),
                }
            }

            if let Some((tok_place, old_p, reuse_bb, cow_bb)) = fused_reuse {
                let (old_ptr, old_ty) = eval_place(
                    &mut builder,
                    old_p,
                    &mut local_strings,
                    &local_vars,
                    &temp_vars,
                )?;
                let hdr = builder.ins().load(types::I64, MemFlags::new(), old_ptr, -8);
                let zero = builder.ins().iconst(types::I64, 0);
                let is_unique = builder.ins().icmp(IntCC::Equal, hdr, zero);
                let fast_tramp = builder.create_block();
                let slow_tramp = builder.create_block();
                builder.set_cold_block(slow_tramp);
                builder.set_cold_block(blocks[cow_bb.0]);
                builder
                    .ins()
                    .brif(is_unique, fast_tramp, &[], slow_tramp, &[]);

                builder.switch_to_block(fast_tramp);
                match tok_place {
                    MirPlace::Local { id, .. } => {
                        write_local(&mut builder, id.0, old_ptr, &local_vars);
                    }
                    MirPlace::Temp(tid) => builder.def_var(temp_vars[&tid.0].0, old_ptr),
                    MirPlace::ReturnSlot => builder.def_var(ret_var, old_ptr),
                    other => {
                        return Err(format!("unsupported FBIP assign target: {other}"));
                    }
                }
                builder.ins().jump(blocks[reuse_bb.0], &[]);

                builder.switch_to_block(slow_tramp);
                let slow_tok = emit_drop_reuse(&mut builder, &rt, meta, old_ptr, &old_ty)?;
                match tok_place {
                    MirPlace::Local { id, .. } => {
                        write_local(&mut builder, id.0, slow_tok, &local_vars);
                    }
                    MirPlace::Temp(tid) => builder.def_var(temp_vars[&tid.0].0, slow_tok),
                    MirPlace::ReturnSlot => builder.def_var(ret_var, slow_tok),
                    other => {
                        return Err(format!("unsupported FBIP assign target: {other}"));
                    }
                }
                builder
                    .ins()
                    .brif(slow_tok, blocks[reuse_bb.0], &[], blocks[cow_bb.0], &[]);
                continue;
            }

            match &bb.terminator {
                MirTerminator::Goto { target } => {
                    builder.ins().jump(blocks[target.0], &[]);
                }
                MirTerminator::SwitchReuse {
                    token,
                    reuse_bb,
                    cow_bb,
                } => {
                    let (tok_v, _) = eval_op(
                        &mut builder,
                        token,
                        &mut local_strings,
                        &local_vars,
                        &temp_vars,
                    )?;
                    builder
                        .ins()
                        .brif(tok_v, blocks[reuse_bb.0], &[], blocks[cow_bb.0], &[]);
                }
                MirTerminator::SwitchBool {
                    cond,
                    then_bb,
                    else_bb,
                } => {
                    let (cv, _) = eval_op(
                        &mut builder,
                        cond,
                        &mut local_strings,
                        &local_vars,
                        &temp_vars,
                    )?;
                    builder
                        .ins()
                        .brif(cv, blocks[then_bb.0], &[], blocks[else_bb.0], &[]);
                }
                MirTerminator::SwitchTry {
                    scrutinee,
                    ok_bb,
                    err_bb,
                } => {
                    let (boxed, box_ty) = eval_op(
                        &mut builder,
                        scrutinee,
                        &mut local_strings,
                        &local_vars,
                        &temp_vars,
                    )?;
                    let ok = if matches!(box_ty, Ty::Result { .. }) {
                        let tag = builder.ins().load(types::I64, MemFlags::new(), boxed, 0);
                        builder.ins().icmp_imm(IntCC::Equal, tag, 0)
                    } else {
                        builder.ins().icmp_imm(IntCC::NotEqual, boxed, 0)
                    };
                    builder
                        .ins()
                        .brif(ok, blocks[ok_bb.0], &[], blocks[err_bb.0], &[]);
                }
                MirTerminator::Return { value: Some(v) } => {
                    let (rv, _) =
                        eval_op(&mut builder, v, &mut local_strings, &local_vars, &temp_vars)?;
                    write_back(&mut builder);
                    if let Some(frame) = frame {
                        builder.ins().store(MemFlags::new(), rv, frame, 0);
                        let done = builder.ins().iconst(types::I64, 0);
                        builder.ins().return_(&[done]);
                    } else {
                        builder.ins().return_(&[rv]);
                    }
                }
                MirTerminator::Return { value: None } | MirTerminator::Unreachable => {
                    write_back(&mut builder);
                    let z = if polling {
                        let call = builder
                            .ins()
                            .call(core_refs["avocet_task_current_cancelled"], &[]);
                        let cancelled = builder.inst_results(call)[0];
                        builder.ins().ineg(cancelled)
                    } else {
                        zero_value(&mut builder, ret_clif_ty)
                    };
                    builder.ins().return_(&[z]);
                }
                other => return Err(format!("unsupported FBIP terminator: {other}")),
            }
        }

        builder.seal_all_blocks();
        builder.finalize();
    }

    jit_unused_loads::remove_unused_slot_loads(&mut ctx.func);
    module.define_function(func_id, ctx).map_err(|e| {
        format!(
            "failed to compile native CFG function '{}': {e:?}",
            cfg.name
        )
    })
}

/// Evaluates a struct `invariant` condition in a native body; `fields` are the struct's field
/// values in declaration order. [`jit_ownership::native_invariants`] admits the conditions.
#[allow(clippy::too_many_arguments)]
fn emit_invariant_condition(
    builder: &mut FunctionBuilder<'_>,
    expr: &HirExpr,
    fields: &[(Value, Ty)],
    rt: &LocalRtRefs,
    strings: &mut LocalStringSource<'_>,
    ptr_ty: Type,
    ret_clif_ty: Type,
    traps: &mut TrapTable,
    is_aot: bool,
) -> Result<(Value, Ty), String> {
    let mut eval = |e: &HirExpr| {
        emit_invariant_condition(
            builder,
            e,
            fields,
            rt,
            strings,
            ptr_ty,
            ret_clif_ty,
            traps,
            is_aot,
        )
    };
    Ok(match &expr.kind {
        HirExprKind::Local(id) => fields
            .get(id.0)
            .cloned()
            .ok_or_else(|| format!("invariant field #{} out of range", id.0))?,
        HirExprKind::IntLit(s) => (
            builder.ins().iconst(types::I64, parse_int_literal(s)?),
            expr.ty.clone(),
        ),
        HirExprKind::FloatLit(s) => (
            builder.ins().f64const(parse_float_literal::<f64>(s)?),
            Ty::F64,
        ),
        HirExprKind::BoolLit(b) => (builder.ins().iconst(types::I64, i64::from(*b)), Ty::Bool),
        HirExprKind::StringLit(s) => (strings.emit_static_string(builder, ptr_ty, s)?, Ty::Str),
        HirExprKind::Unary { op, operand } => {
            let (value, ty) = eval(operand)?;
            let value = match op {
                UnaryOp::Neg if ty == Ty::F64 => builder.ins().fneg(value),
                UnaryOp::Neg => {
                    let id = traps.register_integer_overflow(expr.span, ty.to_string());
                    let check = if is_aot {
                        traps.aot_operand(id)
                    } else {
                        i64::from(id)
                    };
                    let zero = builder.ins().iconst(types::I64, 0);
                    emit_checked_integer_binop(
                        builder,
                        rt.trap,
                        rt.riscv64,
                        ret_clif_ty,
                        BinaryOp::Sub,
                        zero,
                        value,
                        ty == Ty::U64,
                        Some(check),
                        None,
                    )
                }
                UnaryOp::Not => builder.ins().bxor_imm(value, 1),
                UnaryOp::BitNot => emit_bit_not(builder, value, &ty),
                UnaryOp::Await => return Err("'await' in invariant".to_string()),
            };
            (value, ty)
        }
        HirExprKind::Binary { op, left, right } => {
            let (lv, lty) = eval(left)?;
            let (rv, _) = eval(right)?;
            let comparison = matches!(
                op,
                BinaryOp::Eq
                    | BinaryOp::Ne
                    | BinaryOp::Lt
                    | BinaryOp::Le
                    | BinaryOp::Gt
                    | BinaryOp::Ge
            );
            let value = match op {
                BinaryOp::And => builder.ins().band(lv, rv),
                BinaryOp::Or => builder.ins().bor(lv, rv),
                _ if lty == Ty::Str => {
                    let call = builder.ins().call(rt.str_eq, &[lv, rv]);
                    let eq = builder.inst_results(call)[0];
                    match op {
                        BinaryOp::Eq => eq,
                        BinaryOp::Ne => builder.ins().bxor_imm(eq, 1),
                        _ => return Err("unsupported string operator in invariant".to_string()),
                    }
                }
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul if lty.is_int() => {
                    let id = traps.register_integer_overflow(expr.span, lty.to_string());
                    let check = if is_aot {
                        traps.aot_operand(id)
                    } else {
                        i64::from(id)
                    };
                    emit_checked_integer_binop(
                        builder,
                        rt.trap,
                        rt.riscv64,
                        ret_clif_ty,
                        *op,
                        lv,
                        rv,
                        lty == Ty::U64,
                        Some(check),
                        None,
                    )
                }
                BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge if lty == Ty::U64 => {
                    let cmp = builder.ins().icmp(unsigned_order(*op), lv, rv);
                    builder.ins().uextend(types::I64, cmp)
                }
                _ => emit_cfg_binop(builder, *op, lv, rv, lty == Ty::F64)?,
            };
            (value, if comparison { Ty::Bool } else { lty })
        }
        HirExprKind::Field { base, field, .. } if field == "len" => {
            let (value, _) = eval(base)?;
            let call = builder.ins().call(rt.str_len, &[value]);
            (builder.inst_results(call)[0], Ty::I64)
        }
        _ => return Err("unsupported invariant expression in native CFG".to_string()),
    })
}

/// Passes `mut` arguments by address. A binding is copied into a fresh stack slot whose address
/// replaces its value, and [`reload_mut_args`] copies the callee's writes back; MVS gives the
/// callee exclusive access, so nothing observes the copy in between. A field or element that
/// holds a heap value already has an address, in `addresses`.
#[allow(clippy::too_many_arguments)]
fn spill_mut_args(
    builder: &mut FunctionBuilder<'_>,
    args: &[avocet_mir::MirCfgArg],
    values: &mut [(Value, Ty)],
    addresses: &HashMap<usize, Value>,
    local_vars: &HashMap<usize, (Variable, Type, Ty)>,
    temp_vars: &HashMap<usize, (Variable, Type, Ty)>,
    addr_of_slots: &HashMap<usize, StackSlot>,
    ptr_ty: Type,
) -> Result<Vec<(Variable, StackSlot, Type)>, String> {
    let mut spills = Vec::new();
    for (i, (arg, value)) in args.iter().zip(values.iter_mut()).enumerate() {
        if !arg.pass_by_mut {
            continue;
        }
        if let Some(&address) = addresses.get(&i) {
            value.0 = address;
            continue;
        }
        let (var, ct, _) = match &arg.operand {
            MirOperand::Place(MirPlace::Local { id, .. }) => {
                if let Some(&slot) = addr_of_slots.get(&id.0) {
                    value.0 = builder.ins().stack_addr(ptr_ty, slot, 0);
                    continue;
                }
                &local_vars[&id.0]
            }
            MirOperand::Place(MirPlace::Temp(id)) => &temp_vars[&id.0],
            other => return Err(format!("unsupported native 'mut' argument {other}")),
        };
        let slot =
            builder.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
        builder.ins().stack_store(value.0, slot, 0);
        value.0 = builder.ins().stack_addr(ptr_ty, slot, 0);
        spills.push((*var, slot, *ct));
    }
    Ok(spills)
}

/// Reads back the `mut` arguments [`spill_mut_args`] passed by address.
fn reload_mut_args(builder: &mut FunctionBuilder<'_>, spills: &[(Variable, StackSlot, Type)]) {
    for &(var, slot, ct) in spills {
        let value = builder.ins().stack_load(ct, slot, 0);
        builder.def_var(var, value);
    }
}

/// The zero of a Cranelift value type: what an aborted or valueless return yields.
/// Lowers a numeric conversion on Cranelift (`u64(x)`, `i64(x)`, `f64(u)`, `u8(x)`, etc.)
/// according to the finalized 64-bit conversion contract.
pub(super) fn emit_native_numeric_cast(
    builder: &mut FunctionBuilder<'_>,
    trap: FuncRef,
    ret_ty: Type,
    val: Value,
    from_ty: &Ty,
    target_ty: &Ty,
    overflow_trap: Option<i64>,
) -> Value {
    match (from_ty, target_ty) {
        (Ty::U64, Ty::F64) => builder.ins().fcvt_from_uint(types::F64, val),
        (Ty::U64, Ty::F32) => builder.ins().fcvt_from_uint(types::F32, val),
        (from, Ty::F64) if from.is_int() => builder.ins().fcvt_from_sint(types::F64, val),
        (from, Ty::F32) if from.is_int() => builder.ins().fcvt_from_sint(types::F32, val),
        (Ty::F64, Ty::F32) => builder.ins().fdemote(types::F32, val),
        (Ty::F32, Ty::F64) => builder.ins().fpromote(types::F64, val),
        (Ty::F32 | Ty::F64, Ty::U64) => {
            if let Some(operand) = overflow_trap {
                let (zero, limit) = if *from_ty == Ty::F32 {
                    (
                        builder.ins().f32const(0.0_f32),
                        builder.ins().f32const(18446744073709551616.0_f32),
                    )
                } else {
                    (
                        builder.ins().f64const(0.0_f64),
                        builder.ins().f64const(18446744073709551616.0_f64),
                    )
                };
                // Ordered comparisons yield false on NaN and reject negative or >= 2^64 inputs.
                let ge_zero = builder.ins().fcmp(FloatCC::GreaterThanOrEqual, val, zero);
                let lt_limit = builder.ins().fcmp(FloatCC::LessThan, val, limit);
                let fits = builder.ins().band(ge_zero, lt_limit);
                emit_native_check(builder, trap, ret_ty, fits, operand);
            }
            builder.ins().fcvt_to_uint_sat(types::I64, val)
        }
        (Ty::F32 | Ty::F64, target) if target.is_int() => {
            let converted = builder.ins().fcvt_to_sint_sat(types::I64, val);
            if let (Some((min, max)), Some(operand)) = (target.narrow_int_range(), overflow_trap) {
                emit_native_narrow_check(builder, trap, ret_ty, converted, (operand, min, max));
            }
            converted
        }
        (Ty::U64, Ty::U64) => val,
        (Ty::U64, Ty::I64) => {
            if let Some(operand) = overflow_trap {
                let fits = builder
                    .ins()
                    .icmp_imm(IntCC::SignedGreaterThanOrEqual, val, 0);
                emit_native_check(builder, trap, ret_ty, fits, operand);
            }
            val
        }
        (Ty::U64, target) if target.narrow_int_range().is_some() => {
            if let (Some((_, max)), Some(operand)) = (target.narrow_int_range(), overflow_trap) {
                let fits = builder
                    .ins()
                    .icmp_imm(IntCC::UnsignedLessThanOrEqual, val, max);
                emit_native_check(builder, trap, ret_ty, fits, operand);
            }
            val
        }
        (from, Ty::U64) if from.is_int() => {
            if let Some(operand) = overflow_trap {
                let fits = builder
                    .ins()
                    .icmp_imm(IntCC::SignedGreaterThanOrEqual, val, 0);
                emit_native_check(builder, trap, ret_ty, fits, operand);
            }
            val
        }
        (from, target) if from.is_int() && target.narrow_int_range().is_some() => {
            if let (Some((min, max)), Some(operand)) = (target.narrow_int_range(), overflow_trap) {
                emit_native_narrow_check(builder, trap, ret_ty, val, (operand, min, max));
            }
            val
        }
        _ => val,
    }
}

/// Traps with `E3021` (the pre-registered operand of `check`) when `val` lies outside the
/// sized integer range `check` carries, then returns a zero of `ret_ty` from the cold path.
fn emit_native_narrow_check(
    builder: &mut FunctionBuilder<'_>,
    trap: FuncRef,
    ret_ty: Type,
    val: Value,
    (operand, min, max): (i64, i64, i64),
) {
    let offset = builder.ins().iadd_imm(val, min.wrapping_neg());
    let fits = builder
        .ins()
        .icmp_imm(IntCC::UnsignedLessThanOrEqual, offset, max - min);
    emit_native_check(builder, trap, ret_ty, fits, operand);
}

/// Continues when a pool operation returned `ARENA_OK`. `ARENA_EXHAUSTED` raises `E3026` (RFC-0023)
/// with its context; any other status is a broken descriptor contract and traps.
#[allow(clippy::too_many_arguments)]
fn emit_pool_status_check(
    builder: &mut FunctionBuilder<'_>,
    record_context: FuncRef,
    trap: FuncRef,
    ret_ty: Type,
    status: Value,
    kind_code: i64,
    op_code: i64,
    operand: i64,
) {
    let failed_bb = builder.create_block();
    let exhausted_bb = builder.create_block();
    let invariant_bb = builder.create_block();
    let cont_bb = builder.create_block();
    builder.set_cold_block(failed_bb);
    builder.set_cold_block(exhausted_bb);
    builder.set_cold_block(invariant_bb);
    builder.ins().brif(status, failed_bb, &[], cont_bb, &[]);
    builder.switch_to_block(failed_bb);
    let exhausted =
        builder
            .ins()
            .icmp_imm(IntCC::Equal, status, i64::from(avocet_rt::ARENA_EXHAUSTED));
    builder
        .ins()
        .brif(exhausted, exhausted_bb, &[], invariant_bb, &[]);
    builder.switch_to_block(exhausted_bb);
    let kind_val = builder.ins().iconst(types::I64, kind_code);
    let op_val = builder.ins().iconst(types::I64, op_code);
    builder.ins().call(record_context, &[kind_val, op_val]);
    emit_trap_return(builder, trap, ret_ty, operand);
    builder.switch_to_block(invariant_bb);
    emit_trap_return(builder, trap, ret_ty, INVARIANT_TRAP);
    builder.switch_to_block(cont_bb);
}

/// Whether the handle a pool method took was live (an `i8` flag): `ARENA_OK` or `ARENA_STALE`.
/// Any other status is a broken descriptor contract and traps.
/// A trivial scalar as the unsigned integer of its width in an `i64`, as the word entry points
/// of the pool take it (`avocet_arena_set_word_v1`).
fn word_bits(builder: &mut FunctionBuilder<'_>, value: Value) -> Value {
    let ty = builder.func.dfg.value_type(value);
    let int = if ty.is_float() {
        let int_ty = Type::int(ty.bits() as u16).expect("float width");
        builder.ins().bitcast(int_ty, MemFlags::new(), value)
    } else {
        value
    };
    if builder.func.dfg.value_type(int) == types::I64 {
        int
    } else {
        builder.ins().uextend(types::I64, int)
    }
}

fn emit_pool_handle_check(
    builder: &mut FunctionBuilder<'_>,
    trap: FuncRef,
    ret_ty: Type,
    status: Value,
) -> Value {
    // `live` is computed before the branch, so the paths that meet after it pass no block
    // parameter. Only a nonzero status leaves the hot path: a stale handle comes back, any other
    // status raises the invariant trap and returns.
    let live = builder.ins().icmp_imm(IntCC::Equal, status, 0);
    let miss_bb = builder.create_block();
    let invariant_bb = builder.create_block();
    let cont_bb = builder.create_block();
    builder.set_cold_block(miss_bb);
    builder.set_cold_block(invariant_bb);
    builder.ins().brif(status, miss_bb, &[], cont_bb, &[]);
    builder.switch_to_block(miss_bb);
    let stale = builder
        .ins()
        .icmp_imm(IntCC::Equal, status, i64::from(avocet_rt::ARENA_STALE));
    builder.ins().brif(stale, cont_bb, &[], invariant_bb, &[]);
    builder.switch_to_block(invariant_bb);
    emit_trap_return(builder, trap, ret_ty, INVARIANT_TRAP);
    builder.switch_to_block(cont_bb);
    live
}

const INVARIANT_TRAP: i64 = avocet_rt::aot::AotTrapKind::Invariant.with_id(0);

/// Ends the current block by raising `operand` and returning a zero value.
fn emit_trap_return(builder: &mut FunctionBuilder<'_>, trap: FuncRef, ret_ty: Type, operand: i64) {
    let operand = builder.ins().iconst(types::I64, operand);
    builder.ins().call(trap, &[operand]);
    let zero = zero_value(builder, ret_ty);
    builder.ins().return_(&[zero]);
}

fn emit_native_check(
    builder: &mut FunctionBuilder<'_>,
    trap: FuncRef,
    ret_ty: Type,
    condition: Value,
    operand: i64,
) {
    let pass = builder.create_block();
    let fail = builder.create_block();
    builder.set_cold_block(fail);
    builder.ins().brif(condition, pass, &[], fail, &[]);
    builder.switch_to_block(fail);
    let id = builder.ins().iconst(types::I64, operand);
    builder.ins().call(trap, &[id]);
    let zero = zero_value(builder, ret_ty);
    builder.ins().return_(&[zero]);
    builder.switch_to_block(pass);
}

/// Checked integer arithmetic on the native word carrier. Narrow results are
/// subsequently checked against their declared range before publication.
#[allow(clippy::too_many_arguments)]
fn emit_checked_integer_binop(
    builder: &mut FunctionBuilder<'_>,
    trap: FuncRef,
    riscv64: bool,
    ret_ty: Type,
    op: BinaryOp,
    lhs: Value,
    rhs: Value,
    unsigned: bool,
    overflow: Option<i64>,
    division: Option<i64>,
) -> Value {
    if matches!(op, BinaryOp::Div | BinaryOp::Mod) {
        let nonzero = builder.ins().icmp_imm(IntCC::NotEqual, rhs, 0);
        emit_native_check(
            builder,
            trap,
            ret_ty,
            nonzero,
            division.expect("division trap"),
        );
        if unsigned {
            return if op == BinaryOp::Mod {
                builder.ins().urem(lhs, rhs)
            } else {
                builder.ins().udiv(lhs, rhs)
            };
        }
        if op == BinaryOp::Mod {
            // Avoid the hardware MIN % -1 exceptional case.
            let neg1 = builder.ins().icmp_imm(IntCC::Equal, rhs, -1);
            let one = builder.ins().iconst(types::I64, 1);
            let safe = builder.ins().select(neg1, one, rhs);
            return builder.ins().srem(lhs, safe);
        }
        let min = builder.ins().icmp_imm(IntCC::Equal, lhs, i64::MIN);
        let neg1 = builder.ins().icmp_imm(IntCC::Equal, rhs, -1);
        let bad = builder.ins().band(min, neg1);
        let valid = builder.ins().bxor_imm(bad, 1);
        emit_native_check(
            builder,
            trap,
            ret_ty,
            valid,
            overflow.expect("overflow trap"),
        );
        return builder.ins().sdiv(lhs, rhs);
    }
    let (value, bad) = match (op, unsigned, riscv64) {
        (BinaryOp::Add, false, false) => builder.ins().sadd_overflow(lhs, rhs),
        (BinaryOp::Sub, false, false) => builder.ins().ssub_overflow(lhs, rhs),
        (BinaryOp::Mul, false, false) => builder.ins().smul_overflow(lhs, rhs),
        (BinaryOp::Add, true, false) => builder.ins().uadd_overflow(lhs, rhs),
        (BinaryOp::Sub, true, false) => builder.ins().usub_overflow(lhs, rhs),
        (BinaryOp::Mul, true, false) => builder.ins().umul_overflow(lhs, rhs),
        // The RISC-V backend in Cranelift 0.116 cannot lower the overflow
        // instructions above. Derive the same flags from the word result.
        (BinaryOp::Add, false, true) => {
            let value = builder.ins().iadd(lhs, rhs);
            let changed_lhs = builder.ins().bxor(lhs, value);
            let changed_rhs = builder.ins().bxor(rhs, value);
            let sign = builder.ins().band(changed_lhs, changed_rhs);
            (
                value,
                builder.ins().icmp_imm(IntCC::SignedLessThan, sign, 0),
            )
        }
        (BinaryOp::Sub, false, true) => {
            let value = builder.ins().isub(lhs, rhs);
            let different = builder.ins().bxor(lhs, rhs);
            let changed_lhs = builder.ins().bxor(lhs, value);
            let sign = builder.ins().band(different, changed_lhs);
            (
                value,
                builder.ins().icmp_imm(IntCC::SignedLessThan, sign, 0),
            )
        }
        (BinaryOp::Mul, false, true) => {
            let value = builder.ins().imul(lhs, rhs);
            let high = builder.ins().smulhi(lhs, rhs);
            let sign = builder.ins().sshr_imm(value, 63);
            (value, builder.ins().icmp(IntCC::NotEqual, high, sign))
        }
        (BinaryOp::Add, true, true) => {
            let value = builder.ins().iadd(lhs, rhs);
            (
                value,
                builder.ins().icmp(IntCC::UnsignedLessThan, value, lhs),
            )
        }
        (BinaryOp::Sub, true, true) => {
            let value = builder.ins().isub(lhs, rhs);
            (value, builder.ins().icmp(IntCC::UnsignedLessThan, lhs, rhs))
        }
        (BinaryOp::Mul, true, true) => {
            let value = builder.ins().imul(lhs, rhs);
            let high = builder.ins().umulhi(lhs, rhs);
            (value, builder.ins().icmp_imm(IntCC::NotEqual, high, 0))
        }
        _ => unreachable!("not integer arithmetic"),
    };
    let valid = builder.ins().bxor_imm(bad, 1);
    emit_native_check(
        builder,
        trap,
        ret_ty,
        valid,
        overflow.expect("overflow trap"),
    );
    value
}

fn unsigned_order(op: BinaryOp) -> IntCC {
    match op {
        BinaryOp::Lt => IntCC::UnsignedLessThan,
        BinaryOp::Le => IntCC::UnsignedLessThanOrEqual,
        BinaryOp::Gt => IntCC::UnsignedGreaterThan,
        BinaryOp::Ge => IntCC::UnsignedGreaterThanOrEqual,
        _ => unreachable!(),
    }
}

fn zero_value(builder: &mut FunctionBuilder<'_>, ty: Type) -> Value {
    match ty {
        types::F64 => builder.ins().f64const(0.0),
        types::F32 => builder.ins().f32const(0.0),
        types::I128 => {
            let zero = builder.ins().iconst(types::I64, 0);
            builder.ins().uextend(types::I128, zero)
        }
        _ => builder.ins().iconst(ty, 0),
    }
}

fn emit_cfg_binop(
    builder: &mut FunctionBuilder<'_>,
    op: BinaryOp,
    lhs: Value,
    rhs: Value,
    is_float: bool,
) -> Result<Value, String> {
    if !is_float {
        let lhs_ty = builder.func.dfg.value_type(lhs);
        let rhs_ty = builder.func.dfg.value_type(rhs);
        if lhs_ty != rhs_ty {
            let target = if lhs_ty.bits() > rhs_ty.bits() {
                lhs_ty
            } else {
                rhs_ty
            };
            let cast = |builder: &mut FunctionBuilder<'_>, value: Value, from: Type| {
                if from == target {
                    value
                } else if from.bits() < target.bits() {
                    builder.ins().sextend(target, value)
                } else {
                    builder.ins().ireduce(target, value)
                }
            };
            let lhs = cast(builder, lhs, lhs_ty);
            let rhs = cast(builder, rhs, rhs_ty);
            return emit_cfg_binop(builder, op, lhs, rhs, false);
        }
    }
    if is_float {
        Ok(match op {
            BinaryOp::Add => builder.ins().fadd(lhs, rhs),
            BinaryOp::Sub => builder.ins().fsub(lhs, rhs),
            BinaryOp::Mul => builder.ins().fmul(lhs, rhs),
            BinaryOp::Div => builder.ins().fdiv(lhs, rhs),
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => {
                let cc = match op {
                    BinaryOp::Eq => FloatCC::Equal,
                    BinaryOp::Ne => FloatCC::NotEqual,
                    BinaryOp::Lt => FloatCC::LessThan,
                    BinaryOp::Le => FloatCC::LessThanOrEqual,
                    BinaryOp::Gt => FloatCC::GreaterThan,
                    _ => FloatCC::GreaterThanOrEqual,
                };
                let cmp = builder.ins().fcmp(cc, lhs, rhs);
                builder.ins().uextend(types::I64, cmp)
            }
            _ => return Err(format!("unsupported float op in FBIP CFG: {op:?}")),
        })
    } else {
        Ok(match op {
            BinaryOp::Add => builder.ins().iadd(lhs, rhs),
            BinaryOp::Sub => builder.ins().isub(lhs, rhs),
            BinaryOp::Mul => builder.ins().imul(lhs, rhs),
            BinaryOp::Div => builder.ins().sdiv(lhs, rhs),
            BinaryOp::Mod => builder.ins().srem(lhs, rhs),
            BinaryOp::BitAnd => builder.ins().band(lhs, rhs),
            BinaryOp::BitXor => builder.ins().bxor(lhs, rhs),
            BinaryOp::BitOr => builder.ins().bor(lhs, rhs),
            BinaryOp::Shl => builder.ins().ishl(lhs, rhs),
            BinaryOp::Shr if op == BinaryOp::Shr => builder.ins().sshr(lhs, rhs),
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => {
                let cc = match op {
                    BinaryOp::Eq => IntCC::Equal,
                    BinaryOp::Ne => IntCC::NotEqual,
                    BinaryOp::Lt => IntCC::SignedLessThan,
                    BinaryOp::Le => IntCC::SignedLessThanOrEqual,
                    BinaryOp::Gt => IntCC::SignedGreaterThan,
                    BinaryOp::Ge => IntCC::SignedGreaterThanOrEqual,
                    _ => unreachable!(),
                };
                let cmp = builder.ins().icmp(cc, lhs, rhs);
                builder.ins().uextend(types::I64, cmp)
            }
            _ => return Err(format!("unsupported int op in FBIP CFG: {op:?}")),
        })
    }
}

fn emit_cfg_bitop(
    builder: &mut FunctionBuilder<'_>,
    op: BinaryOp,
    lhs: Value,
    rhs: Value,
    ty: &Ty,
) -> Value {
    let width = match ty {
        Ty::I8 | Ty::U8 => 8,
        Ty::I16 | Ty::U16 => 16,
        Ty::I32 | Ty::U32 => 32,
        _ => 64,
    };
    let unsigned = matches!(ty, Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64);
    let value = match op {
        BinaryOp::BitAnd => builder.ins().band(lhs, rhs),
        BinaryOp::BitXor => builder.ins().bxor(lhs, rhs),
        BinaryOp::BitOr => builder.ins().bor(lhs, rhs),
        BinaryOp::Shl => builder.ins().ishl(lhs, rhs),
        BinaryOp::Shr if unsigned => builder.ins().ushr(lhs, rhs),
        BinaryOp::Shr => builder.ins().sshr(lhs, rhs),
        _ => unreachable!("not an integer bitwise operation"),
    };
    if width == 64 || !matches!(op, BinaryOp::Shl) {
        return value;
    }
    let mask = builder.ins().iconst(types::I64, (1_i64 << width) - 1);
    let bits = builder.ins().band(value, mask);
    if unsigned {
        bits
    } else {
        let sh = builder.ins().iconst(types::I64, 64 - width);
        let shifted = builder.ins().ishl(bits, sh);
        builder.ins().sshr(shifted, sh)
    }
}

fn integer_bit_width(ty: &Ty) -> u32 {
    match ty {
        Ty::I8 | Ty::U8 => 8,
        Ty::I16 | Ty::U16 => 16,
        Ty::I32 | Ty::U32 => 32,
        _ => 64,
    }
}

fn integer_type_code(ty: &Ty) -> i64 {
    match ty {
        Ty::I8 => 1,
        Ty::I16 => 2,
        Ty::I32 => 3,
        Ty::I64 => 4,
        Ty::U8 => 5,
        Ty::U16 => 6,
        Ty::U32 => 7,
        Ty::U64 => 8,
        _ => 0,
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_checked_shift(
    builder: &mut FunctionBuilder<'_>,
    record_context: FuncRef,
    trap: FuncRef,
    ret_ty: Type,
    count: Value,
    value_ty: &Ty,
    count_ty: &Ty,
    width: u32,
    trap_operand: i64,
) {
    let width_value = builder.ins().iconst(types::I64, i64::from(width));
    let below_width = builder
        .ins()
        .icmp(IntCC::UnsignedLessThan, count, width_value);
    let valid = if matches!(count_ty, Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64) {
        below_width
    } else {
        let nonnegative = builder
            .ins()
            .icmp_imm(IntCC::SignedGreaterThanOrEqual, count, 0);
        builder.ins().band(nonnegative, below_width)
    };
    let pass = builder.create_block();
    let fail = builder.create_block();
    builder.set_cold_block(fail);
    builder.ins().brif(valid, pass, &[], fail, &[]);
    builder.switch_to_block(fail);
    let value_type_code = builder
        .ins()
        .iconst(types::I64, integer_type_code(value_ty));
    let count_type_code = builder
        .ins()
        .iconst(types::I64, integer_type_code(count_ty));
    let width_value = builder.ins().iconst(types::I64, i64::from(width));
    builder.ins().call(
        record_context,
        &[count, value_type_code, count_type_code, width_value],
    );
    let trap_id = builder.ins().iconst(types::I64, trap_operand);
    builder.ins().call(trap, &[trap_id]);
    let zero = zero_value(builder, ret_ty);
    builder.ins().return_(&[zero]);
    builder.switch_to_block(pass);
}

#[allow(clippy::too_many_arguments)]
fn emit_checked_clamp(
    builder: &mut FunctionBuilder<'_>,
    record_context: FuncRef,
    trap: FuncRef,
    ret_ty: Type,
    value: Value,
    lo: Value,
    hi: Value,
    ty: &Ty,
    bounds_proven_valid: bool,
    trap_operand: i64,
) -> Value {
    let is_float = ty.is_float();
    let unsigned = matches!(ty, Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64);
    if !bounds_proven_valid {
        let valid = if is_float {
            builder.ins().fcmp(FloatCC::LessThanOrEqual, lo, hi)
        } else {
            let cc = if unsigned {
                IntCC::UnsignedLessThanOrEqual
            } else {
                IntCC::SignedLessThanOrEqual
            };
            builder.ins().icmp(cc, lo, hi)
        };
        let pass = builder.create_block();
        let fail = builder.create_block();
        builder.set_cold_block(fail);
        builder.ins().brif(valid, pass, &[], fail, &[]);
        builder.switch_to_block(fail);
        let lo_bits = float_to_word(builder, lo);
        let hi_bits = float_to_word(builder, hi);
        let type_code = builder.ins().iconst(types::I64, numeric_type_code(ty));
        builder
            .ins()
            .call(record_context, &[lo_bits, hi_bits, type_code]);
        let trap_id = builder.ins().iconst(types::I64, trap_operand);
        builder.ins().call(trap, &[trap_id]);
        let zero = zero_value(builder, ret_ty);
        builder.ins().return_(&[zero]);
        builder.switch_to_block(pass);
    }

    let (below, above) = if is_float {
        (
            builder.ins().fcmp(FloatCC::LessThan, value, lo),
            builder.ins().fcmp(FloatCC::GreaterThan, value, hi),
        )
    } else {
        let (lt, gt) = if unsigned {
            (IntCC::UnsignedLessThan, IntCC::UnsignedGreaterThan)
        } else {
            (IntCC::SignedLessThan, IntCC::SignedGreaterThan)
        };
        (
            builder.ins().icmp(lt, value, lo),
            builder.ins().icmp(gt, value, hi),
        )
    };
    let upper = builder.ins().select(above, hi, value);
    builder.ins().select(below, lo, upper)
}

fn numeric_type_code(ty: &Ty) -> i64 {
    match ty {
        Ty::I8 => 1,
        Ty::I16 => 2,
        Ty::I32 => 3,
        Ty::I64 => 4,
        Ty::U8 => 5,
        Ty::U16 => 6,
        Ty::U32 => 7,
        Ty::U64 => 8,
        Ty::F32 => 9,
        Ty::F64 => 10,
        _ => 0,
    }
}

fn emit_bit_not(builder: &mut FunctionBuilder<'_>, value: Value, ty: &Ty) -> Value {
    let result = builder.ins().bnot(value);
    let width = match ty {
        Ty::U8 => 8,
        Ty::U16 => 16,
        Ty::U32 => 32,
        _ => return result,
    };
    builder.ins().band_imm(result, (1_i64 << width) - 1)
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
    const_values: &HashMap<String, ConstVal>,
    traps: &mut TrapTable,
    mut string_src: StringSource<'_>,
    map_descriptors: &mut MapDescriptorCache,
    ptr_ty: Type,
) -> Result<(), String> {
    // An FBIP method that native bodies may call releases its values like an FBIP function;
    // the tree body counts no references and would leak the receiver it reuses.
    if mir_fn.sig.is_async && !meta.owned_cfg_fns.contains(&func_id) {
        return Err(format!(
            "async function '{}' needs a native poll frame",
            mir_fn.sig.name
        ));
    }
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
    let mut native_body = None;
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
        compile_native_cfg_fn(
            module,
            ctx,
            builder_ctx,
            body_id,
            &body,
            meta,
            rt_funcs,
            traps,
            string_src.reborrow(),
            map_descriptors,
            ptr_ty,
        )?;
        native_body = Some(body_id);
    } else if meta.owned_cfg_fns.contains(&func_id) {
        if mir_fn.contracts.is_empty() {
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
        // Contracts are HIR expressions that only the tree translator evaluates. It checks
        // `requires`, snapshots `old(...)` and checks `ensures` around a call to the native
        // body, which borrows the same arguments and returns the owned result.
        // A `mut` parameter is forwarded as the address the wrapper received.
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
        compile_native_cfg_fn(
            module,
            ctx,
            builder_ctx,
            body_id,
            mir_fn,
            meta,
            rt_funcs,
            traps,
            string_src.reborrow(),
            map_descriptors,
            ptr_ty,
        )?;
        native_body = Some(body_id);
    }
    if let Some(body_id) = native_body {
        return jit_contracts::compile_contract_wrapper(
            module,
            ctx,
            builder_ctx,
            func_id,
            mir_fn,
            body_id,
            meta,
            rt_funcs,
            const_values,
            traps,
            string_src,
            ptr_ty,
        );
    }
    Err(match jit_ownership::rejection(&mir_fn.cfg) {
        Some(rejection) => format!(
            "native code generation does not support {} in '{}' yet",
            rejection.what, mir_fn.sig.name
        ),
        None => format!(
            "native code generation does not support '{}' yet",
            mir_fn.sig.name
        ),
    })
}

/// Compiles one inline `test` on the native ownership CFG path and returns `Ok(true)`.
#[allow(clippy::too_many_arguments)]
fn compile_test_fn(
    module: &mut FarJitModule,
    ctx: &mut cranelift_codegen::Context,
    builder_ctx: &mut FunctionBuilderContext,
    func_id: FuncId,
    test: &MirTest,
    meta: &ProgramMeta<'_>,
    rt_funcs: &RtFuncs,
    traps: &mut TrapTable,
    string_pool: &mut StringPool,
    map_descriptors: &mut MapDescriptorCache,
    ptr_ty: Type,
) -> Result<bool, String> {
    if !jit_ownership::use_owned_cfg_test(&test.cfg, meta) {
        return Err(match jit_ownership::rejection(&test.cfg) {
            Some(rejection) => format!("{} is not supported yet", rejection.what),
            None => format!("test '{}' is not supported yet", test.name),
        });
    }
    compile_native_cfg_body(
        module,
        ctx,
        builder_ctx,
        func_id,
        &test.cfg,
        Some(&test.body),
        meta,
        rt_funcs,
        traps,
        StringSource::Jit(string_pool),
        map_descriptors,
        ptr_ty,
        false,
    )?;
    Ok(true)
}

fn collect_old_exprs<'a>(expr: &'a HirExpr, out: &mut Vec<&'a HirExpr>) {
    match &expr.kind {
        HirExprKind::Old { inner, .. } => {
            out.push(inner);
        }
        HirExprKind::Unary { operand, .. } | HirExprKind::Try(operand) => {
            collect_old_exprs(operand, out);
        }
        HirExprKind::Binary { left, right, .. } => {
            collect_old_exprs(left, out);
            collect_old_exprs(right, out);
        }
        HirExprKind::Call { args, .. } => {
            for arg in args {
                collect_old_exprs(arg, out);
            }
        }
        HirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_old_exprs(condition, out);
            if let Some(t) = &then_branch.tail_expr {
                collect_old_exprs(t, out);
            }
            if let Some(e) = else_branch {
                collect_old_exprs(e, out);
            }
        }
        _ => {}
    }
}

pub(crate) fn eval_consts(mir: &MirProgram) -> Result<HashMap<String, ConstVal>, String> {
    let mut map = HashMap::new();
    for c in &mir.consts {
        let val = eval_const_expr(&c.value, &|name, _| map.get(name).cloned())
            .map_err(|err| err.to_string())?;
        map.insert(c.name.clone(), val);
    }
    Ok(map)
}

fn expr_uses_local(expr: &MirExpr, id: LocalId) -> bool {
    match &expr.kind {
        MirExprKind::Local(lid) => *lid == id,
        MirExprKind::Unary { operand, .. } | MirExprKind::Try(operand) => {
            expr_uses_local(operand, id)
        }
        MirExprKind::Binary { left, right, .. } => {
            expr_uses_local(left, id) || expr_uses_local(right, id)
        }
        MirExprKind::Call { args, .. } => args.iter().any(|a| expr_uses_local(&a.expr, id)),
        MirExprKind::Field { base, .. } => expr_uses_local(base, id),
        MirExprKind::Index { base, index } => {
            expr_uses_local(base, id) || expr_uses_local(index, id)
        }
        MirExprKind::Block(blk) => blk
            .tail_expr
            .as_ref()
            .is_some_and(|t| expr_uses_local(t, id)),
        _ => false,
    }
}

fn unwrap_tail_expr(expr: &MirExpr) -> &MirExpr {
    match &expr.kind {
        MirExprKind::Block(blk) if blk.stmts.is_empty() => blk
            .tail_expr
            .as_deref()
            .map(unwrap_tail_expr)
            .unwrap_or(expr),
        _ => expr,
    }
}

/// Matches `alpha * x + y` (or any commutative arrangement) returning `(alpha_expr, swapped)`.
fn match_scale_add_expr<'a>(
    body: &'a MirExpr,
    x_id: LocalId,
    y_id: LocalId,
) -> Option<(&'a MirExpr, bool)> {
    let body = unwrap_tail_expr(body);
    let MirExprKind::Binary {
        op: BinaryOp::Add,
        left,
        right,
        ..
    } = &body.kind
    else {
        return None;
    };
    let check_mul_and_other =
        |mul_side: &'a MirExpr, add_side: &'a MirExpr| -> Option<(&'a MirExpr, bool)> {
            let MirExprKind::Local(add_lid) = add_side.kind else {
                return None;
            };
            let MirExprKind::Binary {
                op: BinaryOp::Mul,
                left: ml,
                right: mr,
                ..
            } = &mul_side.kind
            else {
                return None;
            };
            let (target_mul_id, swapped) = if add_lid == y_id {
                (x_id, false)
            } else if add_lid == x_id {
                (y_id, true)
            } else {
                return None;
            };
            if matches!(mr.kind, MirExprKind::Local(lid) if lid == target_mul_id)
                && !expr_uses_local(ml, x_id)
                && !expr_uses_local(ml, y_id)
            {
                return Some((ml, swapped));
            }
            if matches!(ml.kind, MirExprKind::Local(lid) if lid == target_mul_id)
                && !expr_uses_local(mr, x_id)
                && !expr_uses_local(mr, y_id)
            {
                return Some((mr, swapped));
            }
            None
        };
    check_mul_and_other(left, right).or_else(|| check_mul_and_other(right, left))
}

fn assigns_temp(inst: &MirInst, temp: usize) -> bool {
    matches!(inst, MirInst::Assign { place: MirPlace::Temp(id), .. } if id.0 == temp)
}

/// Can `inst` run between the `zip_map` and the reduce of a fused dot product? It may only
/// release values or compute a new temporary: calls and writes could change the inputs, and a
/// call could also suspend the task.
fn can_run_inside_fused_dot(inst: &MirInst) -> bool {
    match inst {
        MirInst::Drop { .. } | MirInst::StorageLive { .. } | MirInst::StorageDead { .. } => true,
        MirInst::Assign {
            place: MirPlace::Temp(_),
            rvalue,
            ..
        } => matches!(
            rvalue,
            MirRvalue::Lambda { .. }
                | MirRvalue::Use(_)
                | MirRvalue::Unary { .. }
                | MirRvalue::Binary { .. }
                | MirRvalue::NumericConvert { .. }
        ),
        _ => false,
    }
}

/// Matches `x <op> y` returning `0:add, 1:sub, 2:mul, 3:div`.
fn match_zip_binop_expr(body: &MirExpr, x_id: LocalId, y_id: LocalId) -> Option<i64> {
    let body = unwrap_tail_expr(body);
    let MirExprKind::Binary {
        op, left, right, ..
    } = &body.kind
    else {
        return None;
    };
    let (MirExprKind::Local(l), MirExprKind::Local(r)) = (&left.kind, &right.kind) else {
        return None;
    };
    if *l == x_id && *r == y_id {
        match op {
            BinaryOp::Add => Some(0),
            BinaryOp::Sub => Some(1),
            BinaryOp::Mul => Some(2),
            BinaryOp::Div => Some(3),
            _ => None,
        }
    } else if *l == y_id && *r == x_id {
        match op {
            BinaryOp::Add => Some(0),
            BinaryOp::Mul => Some(2),
            _ => None,
        }
    } else {
        None
    }
}

/// Matches `alpha * x + beta`, `alpha * x`, or `x + beta`.
fn match_map_affine_expr(
    body: &MirExpr,
    x_id: LocalId,
) -> Option<(Option<&MirExpr>, Option<&MirExpr>)> {
    let body = unwrap_tail_expr(body);
    match &body.kind {
        MirExprKind::Binary {
            op: BinaryOp::Mul,
            left,
            right,
            ..
        } => {
            if matches!(right.kind, MirExprKind::Local(lid) if lid == x_id)
                && !expr_uses_local(left, x_id)
            {
                Some((Some(left), None))
            } else if matches!(left.kind, MirExprKind::Local(lid) if lid == x_id)
                && !expr_uses_local(right, x_id)
            {
                Some((Some(right), None))
            } else {
                None
            }
        }
        MirExprKind::Binary {
            op: BinaryOp::Add,
            left,
            right,
            ..
        } => {
            if matches!(left.kind, MirExprKind::Local(lid) if lid == x_id)
                && !expr_uses_local(right, x_id)
            {
                return Some((None, Some(right)));
            }
            if matches!(right.kind, MirExprKind::Local(lid) if lid == x_id)
                && !expr_uses_local(left, x_id)
            {
                return Some((None, Some(left)));
            }
            if let Some((alpha, None)) = match_map_affine_expr(left, x_id)
                && !expr_uses_local(right, x_id)
            {
                return Some((alpha, Some(right)));
            }
            if let Some((alpha, None)) = match_map_affine_expr(right, x_id)
                && !expr_uses_local(left, x_id)
            {
                return Some((alpha, Some(left)));
            }
            None
        }
        _ => None,
    }
}

/// Matches `acc + x` or `x + acc`.
fn match_reduce_add_expr(body: &MirExpr, acc_id: LocalId, x_id: LocalId) -> bool {
    let body = unwrap_tail_expr(body);
    matches!(
        &body.kind,
        MirExprKind::Binary {
            op: BinaryOp::Add,
            left,
            right,
            ..
        } if matches!(
            (&left.kind, &right.kind),
            (MirExprKind::Local(l), MirExprKind::Local(r))
                if (*l == acc_id && *r == x_id) || (*l == x_id && *r == acc_id)
        )
    )
}

#[cfg(test)]
mod strict_gate_tests {
    use super::strict_alloc_gate;

    #[test]
    fn native_tests_are_strict_by_default() {
        assert!(strict_alloc_gate(None, false, true));
        assert!(!strict_alloc_gate(None, false, false));
        assert!(!strict_alloc_gate(None, true, true));
    }

    #[test]
    fn the_environment_overrides_the_default() {
        assert!(strict_alloc_gate(Some("1"), false, false));
        assert!(!strict_alloc_gate(Some("0"), false, true));
        assert!(!strict_alloc_gate(Some("1"), true, false));
    }
}

#[cfg(all(test, target_arch = "x86_64"))]
mod far_jit_tests {
    use super::*;
    use cranelift_codegen::binemit::Reloc;

    #[test]
    fn local_calls_and_data_use_address_sized_relocations() {
        let mut flags = settings::builder();
        flags.set("is_pic", "false").unwrap();
        flags.set("use_colocated_libcalls", "false").unwrap();
        let isa = cranelift_native::builder()
            .unwrap()
            .finish(settings::Flags::new(flags))
            .unwrap();
        let mut module = FarJitModule(JITModule::new(JITBuilder::with_isa(
            isa,
            cranelift_module::default_libcall_names(),
        )));
        let sig = module.make_signature();
        let callee = module
            .declare_function("callee", Linkage::Local, &sig)
            .unwrap();
        let mut ctx = module.make_context();
        ctx.func.signature = sig;
        let callee_ref = module.declare_func_in_func(callee, &mut ctx.func);
        let data = module
            .declare_data("data", Linkage::Local, false, false)
            .unwrap();
        let data_ref = module.declare_data_in_func(data, &mut ctx.func);
        let mut builder_ctx = FunctionBuilderContext::new();
        let mut builder = FunctionBuilder::new(&mut ctx.func, &mut builder_ctx);
        let block = builder.create_block();
        builder.switch_to_block(block);
        builder.seal_block(block);
        builder.ins().call(callee_ref, &[]);
        let ptr_ty = module.target_config().pointer_type();
        let address = builder.ins().symbol_value(ptr_ty, data_ref);
        builder
            .ins()
            .store(MemFlags::trusted(), address, address, 0);
        builder.ins().return_(&[]);
        builder.finalize();
        let code = ctx.compile(module.isa(), &mut Default::default()).unwrap();
        let kinds: Vec<_> = code.buffer.relocs().iter().map(|r| r.kind).collect();
        assert_eq!(kinds, [Reloc::Abs8, Reloc::Abs8]);
    }
}
