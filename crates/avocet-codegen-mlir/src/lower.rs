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
use avocet_hir::{FnSig, HirContract, HirExpr, HirExprKind, HirLambdaParam, Ty, ValueLayouts};

/// The 64-bit word of an integer literal (`u64` values above `i64::MAX` as their bit pattern).
fn literal_word(raw: &str) -> i64 {
    avocet_hir::int_literal_value(raw).map_or(0, |v| {
        i64::try_from(v).unwrap_or_else(|_| u64::try_from(v).map_or(0, |u| u as i64))
    })
}
use avocet_mir::{
    BlockId, ContractCheckKind, MirBlock, MirCallee, MirCfgArg, MirCfgBody, MirExpr, MirExprKind,
    MirInst, MirOperand, MirPlace, MirProgram, MirRvalue, MirStmt, MirTerminator, ParamOwnership,
    PromoteFnSpec, PromoteTypeKind, clamp_bounds_are_proven_valid,
};
use avocet_parser::{AssignOp, BinaryOp, UnaryOp};

use crate::dialect::{
    ArithFloatBinOp, ArithIntBinOp, CmpFPred, CmpIPred, MlirAttr, MlirBlock, MlirFunc, MlirModule,
    MlirOp, MlirParam, MlirTerminator, MlirType, MlirValue, ParKernelRegion,
};
use crate::hot_opt::INLINE_HINT_ATTR;

#[path = "native_par.rs"]
mod native_par;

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

/// The Avocet box of a C struct record (Week 96): its size and alignment, and the
/// `(offset, size)` of each field. A nested struct field holds the pointer to its own box.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct CRecordBox {
    pub(crate) size: u64,
    pub(crate) align: u64,
    pub(crate) fields: Vec<(u64, u64)>,
}

/// How a native Release build releases a value of type `ty` (Week 94, RFC-0025), derived directly
/// from the common MIR [`ReleasePlan`](avocet_mir::ReleasePlan), or `None` when unsupported.
/// `w` is a plain word, `s` a string, `l` a list of words, `L` a list of strings, `B(K)` a list
/// of boxes of kind `K`, and `D(K)` a generic list released via `avocet_list_drop_with_drop_at`
/// (ADR-0025 Q1: nested box lists `[[(i64, str)]]`, `[[i64?]]`, `[Map]`, `[Pool]`, etc.). A box
/// kind defines an id (`#n`) that `^n` refers back to in a recursive type:
/// `R#n(SIZE;K@OFFSET,...)` is a record or tuple, `O#n(K)` / `O#n(SIZE;K)` a `T?` box (`none` is
/// null; 16 bytes by default), `X#n(K;K)` / `X#n(SIZE;K;K)` a `Result` box (tag 0 is `Ok`; 16
/// bytes by default) and `E#n(SIZE;K@OFFSET,...|...)` an enum box, a variant like a record. `c` is a function value and `C` a list of them (Week 95). `N` is a list of lists of
/// words, `M` a list of lists of strings, `H` a map and `P` a `std.arena.Pool` (Week 97).
pub(crate) fn release_layout(
    layouts: &ValueLayouts<'_>,
    enums: &EnumDefs,
    ty: &Ty,
) -> Option<String> {
    let plan = avocet_mir::ReleasePlanner::new(layouts, enums.values())
        .plan(ty)
        .ok()?;
    encode_release_plan(layouts, &plan)
}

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

/// Whether a function value of this signature passes each argument and its result as
/// Cranelift's closure adapters do: in one machine word (including `u64`), or an
/// `std.arena.Id` as an `i128` (Week 97).
pub(crate) fn fn_value_words(params: &[Ty], ret: &Ty) -> bool {
    params.iter().all(avocet_mir::native_callable_value) && avocet_mir::native_callable_value(ret)
}

/// The tag and payload types of an enum variant, and the type of the enum that holds it.
type EnumVariantPayloads = (usize, Vec<Ty>, Ty);

/// The capture types of a closure and the attributes of its `ClosureEnvV1`.
type ClosureEnvAttrs = (Vec<Ty>, Vec<(String, MlirAttr)>);

/// The `mut [i64]` parameters, by function name and position, that receive the list itself
/// instead of the address of the caller's variable: the function never stores another list in
/// them. The caller made the list unique, so element writes stay in the list it holds.
type DirectListParams = HashSet<(String, usize)>;

/// Finds the [`DirectListParams`] of `bodies`. MIR marks every operation that can replace the
/// list of a variable: assignment, `make_unique`, a `mut` method such as `push`, and a `mut`
/// argument of a function that itself replaces it.
fn direct_list_params(bodies: &[&MirCfgBody]) -> DirectListParams {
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
fn replaces_list(
    cfg: &MirCfgBody,
    param: &avocet_mir::MirCfgParam,
    direct: &DirectListParams,
) -> bool {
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

fn lower_mir(
    program: &MirProgram,
    options: &MlirLowerOptions,
    wasm: bool,
    native_release: bool,
) -> MlirModule {
    lower_mir_with_externs(program, options, wasm, native_release, &[])
}

fn const_val_to_wasm_operand(
    value: &avocet_hir::const_eval::ConstVal,
    ty: &Ty,
) -> Option<MirOperand> {
    use avocet_hir::const_eval::ConstVal;
    match (value, ty) {
        (ConstVal::Int(n), Ty::Bool) => Some(MirOperand::ConstBool(*n != 0)),
        (ConstVal::Int(n), Ty::U64) => Some(MirOperand::ConstU64((*n as u64).to_string())),
        (ConstVal::Int(n), ty) if ty.is_int() => Some(MirOperand::ConstInt(n.to_string())),
        (ConstVal::F32(n), Ty::F32) => Some(MirOperand::ConstFloat32(format!("{n:?}"))),
        (ConstVal::F64(n), Ty::F64) => Some(MirOperand::ConstFloat(format!("{n:?}"))),
        (ConstVal::Str(s), Ty::Str) => Some(MirOperand::ConstStr(s.clone())),
        _ => None,
    }
}

/// The value of the constant a `ConstRef` names among `consts`, innermost scope last.
fn find_const<'a>(
    consts: &'a [(String, ByteSpan, MirOperand)],
    name: &str,
    decl_span: ByteSpan,
) -> Option<&'a MirOperand> {
    consts
        .iter()
        .rev()
        .find(|(n, span, _)| {
            // `module.NAME` is unique, and its declaration is in another file.
            n == name
                && (n.contains('.') || span.start <= decl_span.start && decl_span.end <= span.end)
        })
        .map(|(_, _, literal)| literal)
}

fn collect_local_wasm_consts(
    block: &MirBlock,
    outer_env: &HashMap<String, avocet_hir::const_eval::ConstVal>,
    out: &mut Vec<(String, ByteSpan, MirOperand)>,
) {
    let mut env = outer_env.clone();
    for stmt in &block.stmts {
        match stmt {
            avocet_mir::MirStmt::Const(c) => {
                if let Ok(value) = avocet_hir::const_eval::eval_const_expr(&c.value, &|name, _| {
                    env.get(name).cloned()
                }) {
                    if let Some(literal) = const_val_to_wasm_operand(&value, &c.ty) {
                        out.push((c.name.clone(), c.span, literal));
                    }
                    env.insert(c.name.clone(), value);
                }
            }
            avocet_mir::MirStmt::While {
                condition, body, ..
            } => {
                collect_local_wasm_consts_expr(condition, &env, out);
                collect_local_wasm_consts(body, &env, out);
            }
            avocet_mir::MirStmt::For { plan, body, .. } => {
                match &plan.source {
                    avocet_mir::MirIterationSource::Expression(expr) => {
                        collect_local_wasm_consts_expr(expr, &env, out);
                    }
                    avocet_mir::MirIterationSource::Range(range) => {
                        collect_local_wasm_consts_expr(&range.start, &env, out);
                        collect_local_wasm_consts_expr(&range.end, &env, out);
                        if let Some(step) = &range.step {
                            collect_local_wasm_consts_expr(step, &env, out);
                        }
                    }
                }
                collect_local_wasm_consts(body, &env, out);
            }
            avocet_mir::MirStmt::Defer { body, .. } => {
                collect_local_wasm_consts_expr(body, &env, out);
            }
            avocet_mir::MirStmt::Assert {
                condition, message, ..
            } => {
                collect_local_wasm_consts_expr(condition, &env, out);
                if let Some(msg) = message {
                    collect_local_wasm_consts_expr(msg, &env, out);
                }
            }
            avocet_mir::MirStmt::Let { value, .. } | avocet_mir::MirStmt::Expr(value) => {
                collect_local_wasm_consts_expr(value, &env, out);
            }
            avocet_mir::MirStmt::Assign { target, value, .. } => {
                collect_local_wasm_consts_expr(target, &env, out);
                collect_local_wasm_consts_expr(value, &env, out);
            }
            avocet_mir::MirStmt::Return {
                value: Some(value), ..
            } => {
                collect_local_wasm_consts_expr(value, &env, out);
            }
            avocet_mir::MirStmt::Return { value: None, .. } => {}
        }
    }
    if let Some(tail) = &block.tail_expr {
        collect_local_wasm_consts_expr(tail, &env, out);
    }
}

fn collect_local_wasm_consts_expr(
    expr: &MirExpr,
    env: &HashMap<String, avocet_hir::const_eval::ConstVal>,
    out: &mut Vec<(String, ByteSpan, MirOperand)>,
) {
    match &expr.kind {
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => {
            collect_local_wasm_consts(b, env, out);
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_local_wasm_consts_expr(condition, env, out);
            collect_local_wasm_consts(then_branch, env, out);
            if let Some(eb) = else_branch {
                collect_local_wasm_consts_expr(eb, env, out);
            }
        }
        MirExprKind::Match { scrutinee, arms } => {
            collect_local_wasm_consts_expr(scrutinee, env, out);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_local_wasm_consts_expr(guard, env, out);
                }
                collect_local_wasm_consts_expr(&arm.body, env, out);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for part in parts {
                if let avocet_mir::MirStringPart::Expr { expr, .. } = part {
                    collect_local_wasm_consts_expr(expr, env, out);
                }
            }
        }
        MirExprKind::ListLit(items) | MirExprKind::TupleLit(items) => {
            for item in items {
                collect_local_wasm_consts_expr(item, env, out);
            }
        }
        MirExprKind::MapLit(entries) => {
            for entry in entries {
                collect_local_wasm_consts_expr(&entry.key, env, out);
                collect_local_wasm_consts_expr(&entry.value, env, out);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            for field in fields {
                collect_local_wasm_consts_expr(&field.value, env, out);
            }
        }
        MirExprKind::Lambda { body, .. }
        | MirExprKind::Unary { operand: body, .. }
        | MirExprKind::Field { base: body, .. }
        | MirExprKind::Try(body)
        | MirExprKind::Old { inner: body, .. } => {
            collect_local_wasm_consts_expr(body, env, out);
        }
        MirExprKind::Binary { left, right, .. }
        | MirExprKind::Index {
            base: left,
            index: right,
        } => {
            collect_local_wasm_consts_expr(left, env, out);
            collect_local_wasm_consts_expr(right, env, out);
        }
        MirExprKind::Call { callee, args } => {
            match callee {
                MirCallee::Method { receiver, .. }
                | MirCallee::BuiltinFloatUnary(_, receiver)
                | MirCallee::BuiltinFloatMinMax { receiver, .. }
                | MirCallee::Dynamic(receiver) => {
                    collect_local_wasm_consts_expr(receiver, env, out);
                }
                _ => {}
            }
            for arg in args {
                collect_local_wasm_consts_expr(&arg.expr, env, out);
            }
        }
        _ => {}
    }
}

type ConstValues = HashMap<String, avocet_hir::const_eval::ConstVal>;

/// The values of the constants a module names, and their literals in source order.
fn program_consts(program: &MirProgram) -> (ConstValues, Vec<(String, ByteSpan, MirOperand)>) {
    let consts = || program.imported_consts.iter().chain(&program.consts);
    let values = avocet_hir::const_eval::eval_consts(consts());
    let literals = consts()
        .filter_map(|c| {
            let literal = const_val_to_wasm_operand(values.get(&c.name)?, &c.ty)?;
            Some((c.name.clone(), c.span, literal))
        })
        .collect();
    (values, literals)
}

fn inline_cfg_consts(cfg: &mut MirCfgBody, consts: &[(String, ByteSpan, MirOperand)]) {
    avocet_mir::for_each_operand_mut(cfg, &mut |op| {
        if let MirOperand::ConstRef { name, decl_span } = op
            && let Some(literal) = find_const(consts, name, *decl_span)
        {
            *op = literal.clone();
        }
    });
}

/// Replaces the constants in the function and method bodies of `program` with their literals,
/// and returns the values of the module's constants.
pub(crate) fn inline_program_consts(program: &mut MirProgram) -> ConstValues {
    let (values, literals) = program_consts(program);
    for f in program
        .functions
        .iter_mut()
        .chain(program.impls.iter_mut().flat_map(|i| &mut i.methods))
    {
        let mut scoped = literals.clone();
        collect_local_wasm_consts(&f.body, &values, &mut scoped);
        inline_cfg_consts(&mut f.cfg, &scoped);
    }
    values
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
            &f.contracts,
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
                &m.contracts,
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
                &[],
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
            &[],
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

/// The element type of a `std.arena.Pool<T>`.
fn pool_elem(ty: &Ty) -> Option<&Ty> {
    match ty {
        Ty::Named { name, args } if name == "std.arena.Pool" => args.first(),
        _ => None,
    }
}

/// The runtime Map key representation for `ty`. Map values use their concrete descriptor.
fn map_key_kind(ty: &Ty) -> Option<avocet_rt::MapKeyKind> {
    use avocet_rt::MapKeyKind;
    Some(match ty {
        Ty::Str => MapKeyKind::String,
        Ty::I64 | Ty::Bool => MapKeyKind::Scalar,
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LlvmMapDescriptorSummary {
    pub abi_version: u32,
    pub flags: u32,
    pub size: usize,
    pub align: usize,
    pub has_clone: bool,
    pub has_drop: bool,
}

/// Computes the LLVM `ValueDescriptorV1` summary for a concrete Map value type using the shared
/// MIR `MapValuePlan` and LLVM release encoder.
pub fn llvm_map_descriptor_summary(
    layouts: &ValueLayouts<'_>,
    enums: &[avocet_hir::HirEnum],
    ty: &Ty,
) -> Option<LlvmMapDescriptorSummary> {
    let enum_defs: EnumDefs = enums.iter().map(|e| (e.name.clone(), e.clone())).collect();
    let (size, align, release) = map_descriptor_attrs(layouts, &enum_defs, ty)?;
    let managed = release != "w";
    Some(LlvmMapDescriptorSummary {
        abi_version: 1,
        flags: 0,
        size,
        align,
        has_clone: managed,
        has_drop: managed,
    })
}

fn map_descriptor_attrs(
    layouts: &ValueLayouts<'_>,
    enums: &EnumDefs,
    ty: &Ty,
) -> Option<(usize, usize, String)> {
    let plan = avocet_mir::MapValuePlanner::new(layouts, enums.values())
        .plan(ty)
        .ok()?;
    let layout = &plan.root().layout;
    let release = encode_release_plan(layouts, &plan)?;
    let llvm_ty = crate::llvm_lower::mlir_ty_to_llvm_ir(&ty_to_mlir(ty));
    if layout.align == 0 || (!matches!(llvm_ty.as_ref(), "ptr") && release != "w") {
        return None;
    }
    Some((layout.size, layout.align, release))
}

fn map_value_layout_attrs(size: usize, align: usize, value_ty: &Ty) -> Vec<(String, MlirAttr)> {
    vec![
        ("value_size".into(), MlirAttr::Int(size as i64)),
        ("value_align".into(), MlirAttr::Int(align as i64)),
        ("value_ty".into(), MlirAttr::Type(ty_to_mlir(value_ty))),
    ]
}

/// The `size`, `align` and `field_offset_<i>` attributes of an aggregate of `layout`.
fn layout_attrs(layout: &avocet_hir::MemoryLayout) -> Vec<(String, MlirAttr)> {
    let mut attrs = vec![
        ("size".into(), MlirAttr::Int(layout.size as i64)),
        ("align".into(), MlirAttr::Int(layout.align as i64)),
    ];
    attrs.extend(
        layout
            .field_offsets
            .iter()
            .enumerate()
            .map(|(index, offset)| {
                (
                    format!("field_offset_{index}"),
                    MlirAttr::Int(*offset as i64),
                )
            }),
    );
    attrs
}

/// The attributes `avocet.pool_new` and `avocet.pool.*` carry for a pool of `elem`: the layout and
/// release encoding of its `ValueDescriptorV1`, and how a read boxes it. `None` when LLVM cannot
/// release the element, which leaves the function to Cranelift.
fn pool_elem_attrs(
    layouts: &ValueLayouts<'_>,
    enums: &EnumDefs,
    elem: &Ty,
) -> Option<Vec<(String, MlirAttr)>> {
    let (size, align, release) = map_descriptor_attrs(layouts, enums, elem)?;
    let mut attrs = map_value_layout_attrs(size, align, elem);
    attrs.push(("value_release".into(), MlirAttr::Str(release)));
    attrs.push((
        "value_signed".into(),
        MlirAttr::Bool(matches!(elem, Ty::I8 | Ty::I16 | Ty::I32)),
    ));
    attrs.push((
        "niche_optional".into(),
        MlirAttr::Bool(avocet_hir::is_niche_optional(&Ty::Optional(Box::new(
            elem.clone(),
        )))),
    ));
    Some(attrs)
}

/// Whether LLVM can build the `ValueDescriptorV1` of a `Pool<elem>`.
pub(crate) fn pool_elem_supported(layouts: &ValueLayouts<'_>, enums: &EnumDefs, elem: &Ty) -> bool {
    map_descriptor_attrs(layouts, enums, elem).is_some()
}

/// Encode the shared MIR [`ReleasePlan`](avocet_mir::ReleasePlan) graph for the LLVM callback
/// generator. All ownership classification and concrete fields come from MIR.
fn encode_release_plan(
    layouts: &ValueLayouts<'_>,
    plan: &avocet_mir::ReleasePlan,
) -> Option<String> {
    /// The managed `fields` of a record or variant as `K@OFFSET,...`.
    fn encode_fields(
        layouts: &ValueLayouts<'_>,
        plan: &avocet_mir::ReleasePlan,
        fields: &[(usize, usize)],
        stack: &mut Vec<(usize, usize)>,
        next: &mut usize,
    ) -> Option<String> {
        let mut parts = Vec::new();
        for (offset, child) in fields {
            let kind = encode(layouts, plan, *child, stack, next)?;
            if kind != "w" {
                parts.push(format!("{kind}@{offset}"));
            }
        }
        Some(parts.join(","))
    }
    fn encode(
        layouts: &ValueLayouts<'_>,
        plan: &avocet_mir::ReleasePlan,
        id: usize,
        stack: &mut Vec<(usize, usize)>,
        next: &mut usize,
    ) -> Option<String> {
        use avocet_mir::{ReleaseClass, RuntimeRelease};
        if let Some((_, label)) = stack.iter().find(|(node, _)| *node == id) {
            return Some(format!("^{label}"));
        }
        let node = &plan.nodes[id];
        match &node.release {
            ReleaseClass::Trivial => return Some("w".into()),
            ReleaseClass::Runtime(RuntimeRelease::String) => return Some("s".into()),
            ReleaseClass::Runtime(RuntimeRelease::Map) => return Some("H".into()),
            ReleaseClass::Runtime(RuntimeRelease::Pool) => return Some("P".into()),
            ReleaseClass::Runtime(RuntimeRelease::PythonObject) => return Some("o".into()),
            ReleaseClass::Runtime(RuntimeRelease::PythonError) => return Some("e".into()),
            ReleaseClass::Runtime(RuntimeRelease::Tensor) => return Some("t".into()),
            ReleaseClass::Runtime(RuntimeRelease::Database) => return Some("d".into()),
            ReleaseClass::Runtime(RuntimeRelease::Network) => return Some("n".into()),
            ReleaseClass::Runtime(RuntimeRelease::Closure) => {
                return match &node.ty {
                    Ty::Fn { params, ret } if fn_value_words(params, ret) => Some("c".into()),
                    _ => None,
                };
            }
            ReleaseClass::List(child) => {
                let elem = &plan.nodes[*child];
                if elem.ty == Ty::Str {
                    return Some("L".into());
                }
                if matches!(elem.release, ReleaseClass::Trivial) {
                    return Some("l".into());
                }
                if matches!(&elem.ty, Ty::Fn { params, ret } if fn_value_words(params, ret)) {
                    return Some("C".into());
                }
                if let ReleaseClass::List(inner) = elem.release {
                    let inner = &plan.nodes[inner];
                    if inner.ty == Ty::Str {
                        return Some("M".into());
                    }
                    if matches!(inner.release, ReleaseClass::Trivial) {
                        return Some("N".into());
                    }
                }
                let kind = encode(layouts, plan, *child, stack, next)?;
                return Some(
                    if matches!(kind.chars().next(), Some('R' | 'O' | 'X' | 'E' | '^')) {
                        format!("B({kind})")
                    } else {
                        format!("D({kind})")
                    },
                );
            }
            ReleaseClass::Product { .. } | ReleaseClass::Variant { .. } => {}
        }
        let label = *next;
        *next += 1;
        stack.push((id, label));
        let encoded = match &node.release {
            ReleaseClass::Product { fields } => {
                let size = layouts.record_layout(&node.ty).ok()?.size;
                let fields = encode_fields(layouts, plan, fields, stack, next)?;
                Some(format!("R#{label}({size};{fields})"))
            }
            ReleaseClass::Variant { variants } => match &node.ty {
                Ty::Optional(_) => {
                    let size = layouts.tagged_box_size(&node.ty).ok()?;
                    let (_, child) = *variants.get(1)?.fields.first()?;
                    let k = encode(layouts, plan, child, stack, next)?;
                    Some(if size == 16 {
                        format!("O#{label}({k})")
                    } else {
                        format!("O#{label}({size};{k})")
                    })
                }
                Ty::Result { .. } => {
                    let size = layouts.tagged_box_size(&node.ty).ok()?;
                    let (_, ok) = *variants.first()?.fields.first()?;
                    let (_, err) = *variants.get(1)?.fields.first()?;
                    let ok = encode(layouts, plan, ok, stack, next)?;
                    let err = encode(layouts, plan, err, stack, next)?;
                    Some(if size == 16 {
                        format!("X#{label}({ok};{err})")
                    } else {
                        format!("X#{label}({size};{ok};{err})")
                    })
                }
                _ => {
                    let variants = variants
                        .iter()
                        .map(|variant| {
                            let fields =
                                encode_fields(layouts, plan, &variant.fields, stack, next)?;
                            Some(format!("{};{fields}", variant.size))
                        })
                        .collect::<Option<Vec<_>>>()?;
                    Some(format!("E#{label}({})", variants.join("|")))
                }
            },
            _ => unreachable!(),
        };
        stack.pop();
        encoded
    }
    encode(layouts, plan, plan.root, &mut Vec::new(), &mut 0)
}

fn py_kind(ty: &Ty) -> i64 {
    match ty {
        Ty::I64 => avocet_rt::PY_KIND_I64,
        Ty::F64 => avocet_rt::PY_KIND_F64,
        Ty::F32 => avocet_rt::PY_KIND_F32,
        Ty::Bool => avocet_rt::PY_KIND_BOOL,
        Ty::Str => avocet_rt::PY_KIND_STR,
        Ty::Unit => avocet_rt::PY_KIND_UNIT,
        Ty::I32 => avocet_rt::PY_KIND_I32,
        Ty::I16 => avocet_rt::PY_KIND_I16,
        Ty::I8 => avocet_rt::PY_KIND_I8,
        Ty::U8 => avocet_rt::PY_KIND_U8,
        Ty::U16 => avocet_rt::PY_KIND_U16,
        Ty::U32 => avocet_rt::PY_KIND_U32,
        Ty::U64 => avocet_rt::PY_KIND_U64,
        Ty::List(inner) => avocet_rt::PY_KIND_LIST | (py_kind(inner) & 0xFF),
        _ => avocet_rt::PY_KIND_OBJECT,
    }
}

fn py_arg_supported(ty: &Ty) -> bool {
    match ty {
        Ty::List(elem) => !matches!(elem.as_ref(), Ty::List(_)) && py_arg_supported(elem),
        Ty::Named { name, .. } => name == avocet_ffi::PY_OBJECT,
        _ => matches!(
            ty,
            Ty::I8
                | Ty::I16
                | Ty::I32
                | Ty::I64
                | Ty::U8
                | Ty::U16
                | Ty::U32
                | Ty::U64
                | Ty::F32
                | Ty::F64
                | Ty::Str
                | Ty::Bool
                | Ty::Unit
        ),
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
    /// Lookup from local variable name -> LocalId index for contract condition lowering.
    name_to_local: HashMap<String, usize>,
    /// Queued `std.par.*` lambda bodies extracted in source order from the structured `MirBlock`.
    par_lambdas: HashMap<ByteSpan, (Vec<HirLambdaParam>, MirExpr)>,
    native_par: native_par::NativePar,
    /// Extra dispatch blocks synthesized for multi-arm `SwitchMatch`.
    extra_blocks: Vec<MlirBlock>,
    /// Kernel constructs of the current `std.par` lambda that have no scalar MLIR lowering yet.
    par_unsupported: Vec<String>,
    /// `requires`/`ensures` conditions of the function by source span, for conditions the
    /// textual contract lowering cannot express (Week 93).
    contracts: Vec<(ByteSpan, HirExpr)>,
    old_slots: HashMap<ByteSpan, MirPlace>,
    capturing_old: bool,
    contract_strings: Vec<MlirValue>,
    /// The record whose struct `invariant` is being lowered: there, local `i` of the condition
    /// names field `i` (Week 97).
    invariant_record: Option<(MlirValue, Ty)>,
    /// Within the right operand of a contract's `and`/`or`: the `i1` that holds when that
    /// operand is evaluated. See [`FnLowerer::guard_contract_int_operands`].
    contract_guard: Option<MlirValue>,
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
            contracts: Vec::new(),
            invariant_record: None,
            contract_guard: None,
            old_slots: HashMap::new(),
            capturing_old: false,
            contract_strings: Vec::new(),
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
    /// `ffi.callback(f)`, `ffi.poll_callbacks()`, `cb.release()` and C functions whose
    /// arguments are C scalars, lists (pinned for the call), and function values, callbacks or
    /// `none` for callback parameters. `None` leaves the call to Cranelift.
    fn lower_native_ffi_call(
        &mut self,
        callee: &str,
        args: &[avocet_mir::MirCfgArg],
        expected_ty: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        let arg_ty = |this: &Self, arg: &avocet_mir::MirCfgArg| match &arg.operand {
            MirOperand::Place(place) => this.place_avo_ty(place),
            MirOperand::ConstInt(_) => Some(Ty::I64),
            MirOperand::ConstU64(_) => Some(Ty::U64),
            MirOperand::ConstFloat(_) => Some(Ty::F64),
            MirOperand::ConstFloat32(_) => Some(Ty::F32),
            MirOperand::ConstBool(_) => Some(Ty::Bool),
            MirOperand::ConstStr(_) => Some(Ty::Str),
            _ => None,
        };
        let is_callback = |ty: &Option<Ty>| matches!(ty, Some(Ty::Named { name, .. }) if name == avocet_ffi::FFI_CALLBACK);
        let generic =
            |this: &mut Self, op: &str, operands, ty: Option<MlirType>, ops: &mut Vec<MlirOp>| {
                let res = ty.as_ref().map(|ty| (this.fresh_val(), ty.clone()));
                ops.push(MlirOp::AvocetGeneric {
                    op_name: op.into(),
                    result: res.clone(),
                    operands,
                    attrs: Vec::new(),
                });
                match res {
                    Some(res) => res,
                    None => (this.emit_default_value(&MlirType::I64, ops), MlirType::I64),
                }
            };
        match callee {
            c if c == "ffi.read_field" || c.starts_with("ffi.read_field$") => {
                let [base, offset] = args else { return None };
                let MirOperand::ConstInt(raw) = &offset.operand else {
                    return None;
                };
                let offset = raw.parse::<i32>().ok()?;
                let ty = expected_ty?.clone();
                let kind = c.strip_prefix("ffi.read_field$").unwrap_or(match ty {
                    MlirType::I1 => "bool",
                    MlirType::I8 => "u8",
                    MlirType::I16 => "u16",
                    MlirType::I32 => "u32",
                    MlirType::I64 => "i64",
                    MlirType::F32 => "f32",
                    MlirType::F64 => "f64",
                    MlirType::AvocetObj => "ptr",
                    _ => return None,
                });
                let base = self.lower_operand(&base.operand, ops);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.ffi_read_field".into(),
                    result: Some((res.clone(), ty.clone())),
                    operands: vec![base],
                    attrs: vec![
                        ("offset".into(), MlirAttr::Int(i64::from(offset))),
                        ("kind".into(), MlirAttr::Str(kind.into())),
                    ],
                });
                return Some((res, ty));
            }
            c if c == "ffi.addr_of" || c.starts_with("ffi.addr_of$") => {
                let [arg] = args else { return None };
                let MirOperand::Place(MirPlace::Local { id, .. }) = &arg.operand else {
                    return None;
                };
                if !self.addr_of_locals.contains(&id.0) {
                    return None;
                }
                let (slot, _) = self.slotted.get(&SlotKey::Local(id.0))?.clone();
                return Some(generic(
                    self,
                    "avocet.ffi_addr_of",
                    vec![(slot, MlirType::AvocetPtr)],
                    Some(MlirType::AvocetObj),
                    ops,
                ));
            }
            // `ffi.callback(f, user_data: N)` binds the user data in the HIR; the call is the same.
            "ffi.callback"
                if matches!(
                    args.first().map(|a| arg_ty(self, a)),
                    Some(Some(Ty::Fn { .. }))
                ) =>
            {
                let closure = self.lower_operand(&args[0].operand, ops);
                return Some(generic(
                    self,
                    "avocet.callback_new",
                    vec![closure],
                    Some(MlirType::I64),
                    ops,
                ));
            }
            "ffi.poll_callbacks" if args.is_empty() => {
                return Some(generic(
                    self,
                    "avocet.callback_poll",
                    vec![],
                    Some(MlirType::I64),
                    ops,
                ));
            }
            // A C string view is the pointer itself; it reads its length or copies itself into
            // a string as Cranelift's native path does (Week 97).
            "ffi.c_str_view" if args.len() == 1 => {
                return Some(self.lower_operand(&args[0].operand, ops));
            }
            ".to_owned" | ".len"
                if args.len() == 1
                    && matches!(arg_ty(self, &args[0]), Some(Ty::Named { name, .. })
                        if name == avocet_ffi::FFI_VIEW) =>
            {
                let view = self.lower_operand(&args[0].operand, ops);
                let (op, ty) = if callee == ".len" {
                    ("avocet.c_strlen", MlirType::I64)
                } else {
                    ("avocet.str_from_c", MlirType::AvocetStr)
                };
                return Some(generic(self, op, vec![view], Some(ty), ops));
            }
            // `ffi.pin(xs)` pins a reference-counted buffer until `guard.release()`; the guard
            // is the buffer pointer itself, as in Cranelift (Week 97).
            "ffi.pin" if args.len() == 1 => {
                let ty = arg_ty(self, &args[0])?;
                let (buffer, buffer_ty) = self.lower_operand(&args[0].operand, ops);
                let guard = self.coerce_type(buffer, &buffer_ty, &MlirType::AvocetObj, ops);
                if avocet_mir::needs_rc(&ty) {
                    generic(
                        self,
                        "avocet.pin_enter",
                        vec![(guard.clone(), MlirType::AvocetObj)],
                        None,
                        ops,
                    );
                }
                return Some((guard, MlirType::AvocetObj));
            }
            ".release"
                if args.len() == 1
                    && matches!(arg_ty(self, &args[0]), Some(Ty::Named { name, .. })
                        if name == avocet_ffi::FFI_PIN_GUARD) =>
            {
                let Some(Ty::Named { args: pinned, .. }) = arg_ty(self, &args[0]) else {
                    unreachable!()
                };
                let (guard, _) = self.lower_operand(&args[0].operand, ops);
                if pinned.first().is_some_and(avocet_mir::needs_rc) {
                    generic(
                        self,
                        "avocet.pin_exit",
                        vec![(guard, MlirType::AvocetObj)],
                        None,
                        ops,
                    );
                }
                return Some((self.emit_default_value(&MlirType::I64, ops), MlirType::I64));
            }
            ".release" if args.len() == 1 && is_callback(&arg_ty(self, &args[0])) => {
                let handle = self.lower_operand(&args[0].operand, ops);
                return Some(generic(
                    self,
                    "avocet.callback_release",
                    vec![handle],
                    None,
                    ops,
                ));
            }
            _ => {}
        }
        let (sig, c_module) = self.foreign.get(callee)?.clone();
        if sig.variadic {
            return None;
        }
        let callback = |ct: &avocet_ffi::CType| match ct {
            avocet_ffi::CType::Fn(cb) => cb.user_data.zip(cb.context).map(|(_, c)| c as usize),
            _ => None,
        };
        let contexts: Vec<usize> = sig.params.iter().filter_map(|p| callback(&p.ty)).collect();
        let visible: Vec<usize> = (0..sig.params.len())
            .filter(|k| !contexts.contains(k))
            .collect();
        if visible.len() != args.len() {
            return None;
        }
        let mut kinds = Vec::with_capacity(args.len());
        for (&k, arg) in visible.iter().zip(args) {
            let ty = arg_ty(self, arg);
            let ct = &sig.params[k].ty;
            let kind = if callback(ct).is_some() {
                match &ty {
                    _ if matches!(arg.operand, MirOperand::ConstNone) => "none",
                    Some(Ty::Fn { .. }) => "fn",
                    _ if is_callback(&ty) => "callback",
                    _ => return None,
                }
            } else if let avocet_ffi::CType::Named(_) = ct {
                // A `c_layout` struct by value (Week 96), passed as `avocet-abi` plans it for
                // the target, as Cranelift does.
                if !matches!(&ty, Some(Ty::Named { name, .. }) if name.starts_with("c:")) {
                    return None;
                }
                "struct"
            } else if ct.is_pointer() {
                match &ty {
                    _ if matches!(arg.operand, MirOperand::ConstNone) => "none",
                    Some(Ty::List(_)) => "list",
                    Some(Ty::Str) => "cstr",
                    // A raw C pointer, null for `none` (Week 96).
                    Some(Ty::Named { name, .. }) if name == avocet_ffi::FFI_PTR => "ptr",
                    Some(Ty::Optional(inner)) if matches!(inner.as_ref(), Ty::Named { name, .. } if name == avocet_ffi::FFI_PTR) => {
                        "ptr"
                    }
                    _ => return None,
                }
            } else {
                let scalar = match ct {
                    avocet_ffi::CType::Float | avocet_ffi::CType::Double => {
                        matches!(ty, Some(Ty::F32 | Ty::F64))
                    }
                    avocet_ffi::CType::Bool
                    | avocet_ffi::CType::Char { .. }
                    // A `u64` is an integer word like `i64` (`u64(xs.len)` for a `size_t`).
                    | avocet_ffi::CType::Int { .. } => {
                        ty.as_ref().is_some_and(|ty| ty.is_int() || *ty == Ty::Bool)
                    }
                    _ => false,
                };
                if !scalar {
                    return None;
                }
                "scalar"
            };
            kinds.push(kind.to_string());
        }
        let ret = match sig.ret {
            avocet_ffi::CType::Void => None,
            avocet_ffi::CType::Float => Some(MlirType::F32),
            avocet_ffi::CType::Double => Some(MlirType::F64),
            avocet_ffi::CType::Bool
            | avocet_ffi::CType::Char { .. }
            | avocet_ffi::CType::Int { .. } => Some(MlirType::I64),
            avocet_ffi::CType::Named(_) => Some(MlirType::AvocetObj),
            // An `ffi.Ptr<T>` (or `ffi.Ptr<T>?`, null for `none`) result (Week 96).
            ref ct if ct.is_pointer() => Some(MlirType::AvocetObj),
            _ => return None,
        };
        // By-value structs: the `c_layout` structs, which LLVM plans for its target with
        // `avocet-abi`, and the Avocet boxes their fields are copied from and to.
        let mut struct_attrs = Vec::new();
        let tags: Vec<&str> = sig
            .params
            .iter()
            .map(|p| &p.ty)
            .chain([&sig.ret])
            .filter_map(|ct| match ct {
                avocet_ffi::CType::Named(tag) => Some(tag.as_str()),
                _ => None,
            })
            .collect();
        if !tags.is_empty() {
            let (module, structs) = c_module.as_ref();
            let mut boxes = std::collections::BTreeMap::new();
            for tag in tags {
                let record = avocet_ffi::CRecord::build(module, tag, structs).ok()?;
                self.c_record_boxes(&record, &mut boxes)?;
            }
            struct_attrs = vec![
                ("module".to_string(), MlirAttr::Str(module.clone())),
                (
                    "structs".to_string(),
                    MlirAttr::Str(serde_json::to_string(structs).ok()?),
                ),
                (
                    "records".to_string(),
                    MlirAttr::Str(serde_json::to_string(&boxes).ok()?),
                ),
            ];
        }
        let mut operands = Vec::new();
        for (arg, kind) in args.iter().zip(&kinds) {
            if kind != "none" {
                operands.push(self.lower_operand(&arg.operand, ops));
            }
        }
        let res = ret.map(|ty| (self.fresh_val(), ty));
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.c_call".into(),
            result: res.clone(),
            operands,
            attrs: vec![
                (
                    "sig".into(),
                    MlirAttr::Str(serde_json::to_string(&sig).ok()?),
                ),
                ("kinds".into(), MlirAttr::StrArray(kinds)),
            ]
            .into_iter()
            .chain(struct_attrs)
            .collect(),
        });
        Some(match res {
            Some((value, ty)) => {
                let want = expected_ty.cloned().unwrap_or_else(|| ty.clone());
                let value = self.coerce_type(value, &ty, &want, ops);
                (value, want)
            }
            None => (self.emit_default_value(&MlirType::I64, ops), MlirType::I64),
        })
    }

    /// Python FFI dynamic bridge calls (`use py`, `py.*`, `py.Object`, `PyError`), matching
    /// Cranelift's `jit_py` and `avocet-rt`'s runtime CPython glue.
    fn lower_native_py_call(
        &mut self,
        callee: &str,
        args: &[avocet_mir::MirCfgArg],
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        if args.iter().any(|arg| arg.pass_by_mut) {
            return None;
        }
        let operand_ty = |this: &Self, operand: &MirOperand| -> Option<Ty> {
            match operand {
                MirOperand::Place(place) => this.place_avo_ty(place),
                MirOperand::ConstInt(_) => Some(Ty::I64),
                MirOperand::ConstU64(_) => Some(Ty::U64),
                MirOperand::ConstFloat(_) => Some(Ty::F64),
                MirOperand::ConstFloat32(_) => Some(Ty::F32),
                MirOperand::ConstBool(_) => Some(Ty::Bool),
                MirOperand::ConstStr(_) => Some(Ty::Str),
                MirOperand::ConstUnit => Some(Ty::Unit),
                MirOperand::ConstRef { name, decl_span } => {
                    match find_const(this.const_literals, name, *decl_span)? {
                        MirOperand::ConstInt(_) => Some(Ty::I64),
                        MirOperand::ConstU64(_) => Some(Ty::U64),
                        MirOperand::ConstFloat(_) => Some(Ty::F64),
                        MirOperand::ConstFloat32(_) => Some(Ty::F32),
                        MirOperand::ConstBool(_) => Some(Ty::Bool),
                        MirOperand::ConstStr(_) => Some(Ty::Str),
                        MirOperand::ConstUnit => Some(Ty::Unit),
                        _ => None,
                    }
                }
                _ => None,
            }
        };
        let py_local = self.wasm_named_receivers.contains_key("py");
        let py_runtime = |this: &mut Self,
                          symbol: &str,
                          operands: Vec<(MlirValue, MlirType)>,
                          kind: Option<i64>,
                          res_ty: MlirType,
                          ops: &mut Vec<MlirOp>| {
            let res = this.fresh_val();
            let mut attrs = vec![("symbol".to_string(), MlirAttr::Str(symbol.to_string()))];
            if let Some(kind) = kind {
                attrs.push(("kind".to_string(), MlirAttr::Int(kind)));
            }
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.py_runtime".into(),
                result: Some((res.clone(), res_ty.clone())),
                operands,
                attrs,
            });
            (res, res_ty)
        };

        // 1. Module calls (`py.__call$<module>$<path>`), attribute reads (leading `.` in path),
        //    and `py.eval(src)` (which calls `builtins.eval`). `prepare_native_mir` may prefix
        //    narrow-integer returns with `py.__ret$<kind>$` before widening CFG integers.
        let (inner_callee, ret_kind_override) = if let Some(rest) = callee.strip_prefix("py.__ret$")
            && let Some((kind_str, inner)) = rest.split_once('$')
            && let Ok(kind) = kind_str.parse::<i64>()
        {
            (inner, Some(kind))
        } else {
            (callee, None)
        };
        let module_call = if inner_callee == "py.eval" && !py_local {
            Some(("builtins", "eval"))
        } else {
            inner_callee
                .strip_prefix("py.__call$")
                .and_then(|rest| rest.split_once('$'))
        };
        if let Some((module, path)) = module_call {
            let attr = path.strip_prefix('.');
            if attr.is_some() && !args.is_empty() {
                return None;
            }
            let mut arg_kinds = Vec::with_capacity(args.len());
            for arg in args {
                let ty = operand_ty(self, &arg.operand)?;
                if !py_arg_supported(&ty) {
                    return None;
                }
                arg_kinds.push(py_kind(&ty).to_string());
            }
            let operands: Vec<_> = args
                .iter()
                .map(|arg| self.lower_operand(&arg.operand, ops))
                .collect();
            let ret_ok = match expected_avo_ty {
                Some(Ty::Result { ok, .. }) => Some(ok.as_ref()),
                other => other,
            };
            let ret_kind = ret_kind_override
                .unwrap_or_else(|| ret_ok.map_or(avocet_rt::PY_KIND_OBJECT, py_kind));
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.py_call".into(),
                result: Some((res.clone(), MlirType::AvocetObj)),
                operands,
                attrs: vec![
                    ("module".into(), MlirAttr::Str(module.to_string())),
                    (
                        "path".into(),
                        MlirAttr::Str(attr.unwrap_or(path).to_string()),
                    ),
                    ("attr".into(), MlirAttr::Bool(attr.is_some())),
                    ("arg_kinds".into(), MlirAttr::StrArray(arg_kinds)),
                    ("ret_kind".into(), MlirAttr::Int(ret_kind)),
                ],
            });
            return Some((res, MlirType::AvocetObj));
        }

        // 2. Built-in `py.*` namespace (only when no local named `py` shadows it).
        if !py_local {
            match (callee, args) {
                ("py.available", []) => {
                    return Some(py_runtime(
                        self,
                        "avocet_py_available",
                        Vec::new(),
                        None,
                        MlirType::I1,
                        ops,
                    ));
                }
                ("py.free_threaded", []) => {
                    return Some(py_runtime(
                        self,
                        "avocet_py_free_threaded",
                        Vec::new(),
                        None,
                        MlirType::I1,
                        ops,
                    ));
                }
                ("py.version", []) => {
                    return Some(py_runtime(
                        self,
                        "avocet_py_version",
                        Vec::new(),
                        None,
                        MlirType::AvocetStr,
                        ops,
                    ));
                }
                ("py.as_buffer" | "py.as_writable_buffer", [list_arg]) => {
                    let Some(Ty::List(elem)) = operand_ty(self, &list_arg.operand) else {
                        return None;
                    };
                    if !(elem.is_numeric() || *elem == Ty::Bool) {
                        return None;
                    }
                    let list = self.lower_operand(&list_arg.operand, ops);
                    let symbol = if callee == "py.as_buffer" {
                        "avocet_py_as_buffer"
                    } else {
                        "avocet_py_as_writable_buffer"
                    };
                    return Some(py_runtime(
                        self,
                        symbol,
                        vec![list],
                        Some(py_kind(&elem)),
                        MlirType::AvocetObj,
                        ops,
                    ));
                }
                ("py.as_buffer" | "py.as_writable_buffer", [list_arg, kind_arg]) => {
                    let MirOperand::ConstInt(raw_kind) = &kind_arg.operand else {
                        return None;
                    };
                    let kind = raw_kind.parse::<i64>().ok()?;
                    if !matches!(operand_ty(self, &list_arg.operand), Some(Ty::List(_))) {
                        return None;
                    }
                    let list = self.lower_operand(&list_arg.operand, ops);
                    let symbol = if callee == "py.as_buffer" {
                        "avocet_py_as_buffer"
                    } else {
                        "avocet_py_as_writable_buffer"
                    };
                    return Some(py_runtime(
                        self,
                        symbol,
                        vec![list],
                        Some(kind),
                        MlirType::AvocetObj,
                        ops,
                    ));
                }
                ("py.to_dlpack", [list_arg]) => {
                    let Some(Ty::List(elem)) = operand_ty(self, &list_arg.operand) else {
                        return None;
                    };
                    if !matches!(elem.as_ref(), Ty::F32 | Ty::F64 | Ty::I32 | Ty::I64) {
                        return None;
                    }
                    let list = self.lower_operand(&list_arg.operand, ops);
                    return Some(py_runtime(
                        self,
                        "avocet_py_to_dlpack",
                        vec![list],
                        Some(py_kind(&elem)),
                        MlirType::AvocetObj,
                        ops,
                    ));
                }
                ("py.from_dlpack", [obj_arg]) => {
                    if operand_ty(self, &obj_arg.operand)
                        .as_ref()
                        .and_then(Ty::named_type_name)
                        != Some(avocet_ffi::PY_OBJECT)
                    {
                        return None;
                    }
                    let obj = self.lower_operand(&obj_arg.operand, ops);
                    return Some(py_runtime(
                        self,
                        "avocet_py_from_dlpack",
                        vec![obj],
                        None,
                        MlirType::AvocetObj,
                        ops,
                    ));
                }
                ("py.dlpack_to_list", [obj_arg]) => {
                    if operand_ty(self, &obj_arg.operand)
                        .as_ref()
                        .and_then(Ty::named_type_name)
                        != Some(avocet_ffi::PY_OBJECT)
                    {
                        return None;
                    }
                    let ret_ok = match expected_avo_ty {
                        Some(Ty::Result { ok, .. }) => Some(ok.as_ref()),
                        other => other,
                    };
                    let kind = match ret_ok {
                        Some(Ty::List(inner)) => py_kind(inner),
                        _ => avocet_rt::PY_KIND_OBJECT,
                    };
                    let obj = self.lower_operand(&obj_arg.operand, ops);
                    return Some(py_runtime(
                        self,
                        "avocet_py_dlpack_to_list",
                        vec![obj],
                        Some(kind),
                        MlirType::AvocetObj,
                        ops,
                    ));
                }
                _ => {}
            }
        }

        // 3. `PyError` and `py.Object` methods.
        if let Some((receiver_arg, rest)) = args.split_first()
            && let Some(recv_ty) = operand_ty(self, &receiver_arg.operand)
        {
            match recv_ty.named_type_name() {
                Some(name) if name == avocet_ffi::PY_ERROR && rest.is_empty() => {
                    let symbol = match callee {
                        ".type_name" => "avocet_py_err_type",
                        ".message" => "avocet_py_err_message",
                        _ => return None,
                    };
                    let recv = self.lower_operand(&receiver_arg.operand, ops);
                    return Some(py_runtime(
                        self,
                        symbol,
                        vec![recv],
                        None,
                        MlirType::AvocetStr,
                        ops,
                    ));
                }
                Some(name) if name == avocet_ffi::PY_OBJECT => match (callee, rest) {
                    (".attr", [name_arg])
                        if operand_ty(self, &name_arg.operand) == Some(Ty::Str) =>
                    {
                        let recv = self.lower_operand(&receiver_arg.operand, ops);
                        let attr_name = self.lower_operand(&name_arg.operand, ops);
                        return Some(py_runtime(
                            self,
                            "avocet_py_getattr",
                            vec![recv, attr_name],
                            None,
                            MlirType::AvocetObj,
                            ops,
                        ));
                    }
                    (".len", []) => {
                        let recv = self.lower_operand(&receiver_arg.operand, ops);
                        return Some(py_runtime(
                            self,
                            "avocet_py_len",
                            vec![recv],
                            None,
                            MlirType::AvocetObj,
                            ops,
                        ));
                    }
                    (method, []) => {
                        let kind = match method {
                            ".to_f64" => avocet_rt::PY_KIND_F64,
                            ".to_f32" => avocet_rt::PY_KIND_F32,
                            ".to_i64" => avocet_rt::PY_KIND_I64,
                            ".to_bool" => avocet_rt::PY_KIND_BOOL,
                            ".to_str" => avocet_rt::PY_KIND_STRINGIFY,
                            ".to_f64_list" => avocet_rt::PY_KIND_LIST | avocet_rt::PY_KIND_F64,
                            ".to_i64_list" => avocet_rt::PY_KIND_LIST | avocet_rt::PY_KIND_I64,
                            _ => return None,
                        };
                        let recv = self.lower_operand(&receiver_arg.operand, ops);
                        return Some(py_runtime(
                            self,
                            "avocet_py_convert",
                            vec![recv],
                            Some(kind),
                            MlirType::AvocetObj,
                            ops,
                        ));
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        None
    }

    /// Adds the Avocet box of the C struct record `record` and of its nested structs to `out`.
    fn c_record_boxes(
        &self,
        record: &avocet_ffi::CRecord,
        out: &mut std::collections::BTreeMap<String, CRecordBox>,
    ) -> Option<()> {
        if out.contains_key(&record.name) {
            return Some(());
        }
        let ty = Ty::Named {
            name: record.name.clone(),
            args: Vec::new(),
        };
        let layout = self.value_layouts.record_layout(&ty).ok()?;
        let field_tys = self.value_layouts.record_field_types(&ty).ok()?;
        if field_tys.len() != record.fields.len() {
            return None;
        }
        let mut fields = Vec::with_capacity(field_tys.len());
        for (((_, part), field_ty), offset) in record
            .fields
            .iter()
            .zip(&field_tys)
            .zip(&layout.field_offsets)
        {
            if let avocet_ffi::CPart::Nested(inner) = part {
                self.c_record_boxes(inner, out)?;
            }
            let size = self.value_layouts.memory_layout(field_ty).ok()?.size;
            fields.push((*offset as u64, size as u64));
        }
        out.insert(
            record.name.clone(),
            CRecordBox {
                size: layout.size as u64,
                align: layout.align as u64,
                fields,
            },
        );
        Some(())
    }

    /// The element `stride` of `avocet.list_push`, which native LLVM needs to push anything
    /// but a word.
    fn list_push_attrs(&self, elem: &Ty) -> Vec<(String, MlirAttr)> {
        self.value_layouts
            .memory_layout(elem)
            .map(|layout| {
                vec![
                    ("stride".to_string(), MlirAttr::Int(layout.stride as i64)),
                    ("elem_size".to_string(), MlirAttr::Int(layout.size as i64)),
                ]
            })
            .unwrap_or_default()
    }

    fn list_mutation_attrs(&self, elem: &Ty) -> Vec<(String, MlirAttr)> {
        let mut attrs = self.list_push_attrs(elem);
        attrs.retain(|(key, _)| key != "elem_size");
        let size = self
            .value_layouts
            .memory_layout(elem)
            .map_or(8, |layout| layout.size.max(1));
        attrs.push(("elem_size".into(), MlirAttr::Int(size as i64)));
        attrs.push(("elem_rc".into(), MlirAttr::Bool(avocet_mir::needs_rc(elem))));
        attrs.push(("elem_avocet_ty".into(), MlirAttr::Str(elem.to_string())));
        if let Ok(layout) = self.value_layouts.memory_layout(elem) {
            attrs.push(("value_size".into(), MlirAttr::Int(layout.size as i64)));
        }
        if let Ok(size) = self
            .value_layouts
            .tagged_box_size(&Ty::Optional(Box::new(elem.clone())))
        {
            attrs.push(("box_size".into(), MlirAttr::Int(size as i64)));
        }
        attrs.push((
            "elem_ty".into(),
            MlirAttr::Str(ty_to_mlir(elem).to_string()),
        ));
        attrs
    }

    /// Layout attributes of `avocet.make_unique` for a value of type `ty`: its `kind`
    /// (`record`, `tuple`, `list` or `pool`), and for a record or tuple its `words` and the
    /// `heap_mask` of the words that hold heap values (word `i` is bit `i`); for a list whether
    /// its elements are heap values (`elem_rc`).
    fn make_unique_attrs(&self, ty: &Ty) -> Vec<(String, MlirAttr)> {
        let mut attrs = vec![("ty".to_string(), MlirAttr::Str(ty.to_string()))];
        let words: Option<Vec<Ty>> = match ty {
            Ty::Tuple(elems) => Some(elems.clone()),
            Ty::Named { name, .. } => self
                .struct_fields
                .get(name)
                .map(|fields| fields.iter().map(|(_, t)| t.clone()).collect()),
            _ => None,
        };
        let kind = match (ty, &words) {
            (Ty::List(elem), _) => {
                attrs.push((
                    "elem_rc".to_string(),
                    MlirAttr::Bool(avocet_mir::needs_rc(elem)),
                ));
                if let Ok(layout) = self.value_layouts.memory_layout(elem) {
                    attrs.push(("stride".into(), MlirAttr::Int(layout.stride as i64)));
                }
                "list"
            }
            (Ty::Map { .. }, _) => "map",
            (Ty::Tuple(_), Some(_)) => "tuple",
            (_, Some(_)) => "record",
            _ => "pool",
        };
        if let Some(words) = words {
            let mask = words
                .iter()
                .take(64)
                .enumerate()
                .filter(|(_, t)| avocet_mir::needs_rc(t))
                .fold(0u64, |m, (i, _)| m | (1 << i));
            attrs.push(("words".to_string(), MlirAttr::Int(words.len() as i64)));
            attrs.push(("heap_mask".to_string(), MlirAttr::Int(mask as i64)));
            if let Ok(layout) = self.value_layouts.record_layout(ty) {
                attrs.push(("size".into(), MlirAttr::Int(layout.size as i64)));
                attrs.push(("align".into(), MlirAttr::Int(layout.align as i64)));
                attrs.extend(
                    layout
                        .field_offsets
                        .iter()
                        .enumerate()
                        .map(|(index, offset)| {
                            (
                                format!("field_offset_{index}"),
                                MlirAttr::Int(*offset as i64),
                            )
                        }),
                );
                if let Ok(field_types) = self.value_layouts.record_field_types(ty) {
                    let rc: Vec<usize> = field_types
                        .iter()
                        .enumerate()
                        .filter(|(_, field_ty)| avocet_mir::needs_rc(field_ty))
                        .filter_map(|(index, _)| layout.field_offsets.get(index).copied())
                        .collect();
                    // `avocet_cow_record` copies whole words and dups the words of a mask:
                    // the native layout in words, when its size and heap fields align to them
                    // (Week 97).
                    let words = layout.size / 8;
                    if layout.size % 8 == 0
                        && (1..=64).contains(&words)
                        && rc.iter().all(|offset| offset % 8 == 0)
                    {
                        let mask = rc.iter().fold(0u64, |m, offset| m | (1 << (offset / 8)));
                        attrs.push(("cow_words".into(), MlirAttr::Int(words as i64)));
                        attrs.push(("cow_mask".into(), MlirAttr::Int(mask as i64)));
                    } else if rc.is_empty() {
                        // No heap field: copied by its size (`avocet_cow_bytes`).
                        attrs.push(("cow_bytes".into(), MlirAttr::Bool(true)));
                    }
                    let rc_offsets = rc.iter().map(usize::to_string).collect();
                    attrs.push(("rc_offsets".into(), MlirAttr::StrArray(rc_offsets)));
                }
            }
        }
        attrs.push(("kind".to_string(), MlirAttr::Str(kind.to_string())));
        attrs
    }

    /// The tag and payload types of `Enum.Variant` when native Release may build its box:
    /// any concrete enum of this program whose common `ReleasePlan` has a valid native release
    /// layout, including generic and direct, indirect, or mutually recursive enums.
    fn native_enum_variant(
        &self,
        name: &str,
        arity: usize,
        expected: Option<&Ty>,
    ) -> Option<(i64, Vec<Ty>)> {
        let (tag, tys, enum_ty) = self.enum_variant_payloads(name, arity, expected)?;
        release_layout(self.value_layouts, self.enum_defs, &enum_ty)?;
        Some((tag as i64, tys))
    }

    /// The tag, payload types and enum type of `Enum.Variant` with `arity` payloads, where
    /// `expected` is the type of the enum value it builds.
    fn enum_variant_payloads(
        &self,
        name: &str,
        arity: usize,
        expected: Option<&Ty>,
    ) -> Option<EnumVariantPayloads> {
        let (enum_name, variant) = name.rsplit_once('.')?;
        let def = self.enum_defs.get(enum_name)?;
        // A generic enum takes its type arguments from the instance the call builds (Week 95).
        let args = if def.generic_params.is_empty() {
            Vec::new()
        } else {
            match expected {
                Some(Ty::Named { args, .. }) if args.len() == def.generic_params.len() => {
                    args.clone()
                }
                // A unit variant's box holds only its tag, whatever the type arguments.
                None if arity == 0 => vec![Ty::I64; def.generic_params.len()],
                _ => return None,
            }
        };
        let tag = def.variants.iter().position(|v| v.name == variant)?;
        let tys = def.variant_payloads(tag, &args)?;
        let enum_ty = Ty::Named {
            name: enum_name.to_string(),
            args,
        };
        (tys.len() == arity).then_some((tag, tys, enum_ty))
    }

    /// The field names of the struct variant `Enum.Variant`, in declaration order.
    fn struct_variant_fields(&self, name: &str) -> Option<Vec<String>> {
        let (enum_name, variant) = name.rsplit_once('.')?;
        let def = self.enum_defs.get(enum_name)?;
        def.variants.iter().find_map(|v| match &v.kind {
            avocet_hir::HirEnumVariantKind::Struct(fields) if v.name == variant => {
                Some(fields.iter().map(|f| f.name.clone()).collect())
            }
            _ => None,
        })
    }

    /// The `avocet.enum_new` attributes of a box of variant `tag` holding `payloads`.
    fn enum_box_attrs(&self, name: &str, tag: i64, payloads: &[Ty]) -> Vec<(String, MlirAttr)> {
        let mut attrs = vec![
            ("variant".into(), MlirAttr::Str(name.to_string())),
            ("tag".into(), MlirAttr::Int(tag)),
        ];
        if let Ok(layout) = self.value_layouts.enum_box_layout(payloads) {
            attrs.extend(layout_attrs(&layout));
        }
        attrs
    }

    /// Byte offset of payload `index` of variant `variant` in the box `operand` holds.
    fn payload_offset(&self, operand: &MirOperand, variant: usize, index: usize) -> Option<usize> {
        let MirOperand::Place(place) = operand else {
            return None;
        };
        match self.place_avo_ty(place)? {
            Ty::Optional(_) | Ty::Result { .. } => {
                (index == 0).then_some(avocet_hir::BOX_PAYLOAD_OFFSET)
            }
            Ty::Named { name, args } => {
                let payloads = self
                    .enum_defs
                    .get(&name)?
                    .variant_payloads(variant, &args)?;
                let layout = self.value_layouts.enum_box_layout(&payloads).ok()?;
                layout.field_offsets.get(index).copied()
            }
            _ => None,
        }
    }

    /// The layout and release metadata for the closure's captures.
    fn closure_env_attrs(&self, args: &[avocet_mir::MirCfgArg]) -> Option<ClosureEnvAttrs> {
        let captures = args
            .iter()
            .map(|arg| match &arg.operand {
                MirOperand::Place(place) => self.place_avo_ty(place),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        let planner = avocet_mir::ReleasePlanner::new(self.value_layouts, self.enum_defs.values());
        let mut attrs = self.record_layout_attrs(&Ty::Tuple(captures.clone()));
        for (index, ty) in captures.iter().enumerate() {
            if self.wasm {
                let size = self.value_layouts.memory_layout(ty).ok()?.size;
                attrs.extend([
                    (format!("value_size_{index}"), MlirAttr::Int(size as i64)),
                    (
                        format!("capture_type_{index}"),
                        MlirAttr::Str(ty.to_string()),
                    ),
                ]);
                if avocet_mir::needs_rc(ty) {
                    attrs.push((
                        format!("capture_release_{index}"),
                        MlirAttr::Str(ty.to_string()),
                    ));
                }
                continue;
            }
            let (size, align, release) =
                map_descriptor_attrs(self.value_layouts, self.enum_defs, ty)?;
            let pinned = planner.plan(ty).ok()?.is_foreign_buffer();
            attrs.extend([
                (format!("value_size_{index}"), MlirAttr::Int(size as i64)),
                (format!("value_align_{index}"), MlirAttr::Int(align as i64)),
                (format!("value_release_{index}"), MlirAttr::Str(release)),
                (format!("pinned_{index}"), MlirAttr::Bool(pinned)),
            ]);
        }
        Some((captures, attrs))
    }

    fn field_offset(&self, record: &Ty, field: &str) -> Option<usize> {
        let index = match record {
            Ty::Tuple(fields) => field.parse::<usize>().ok().filter(|i| *i < fields.len())?,
            Ty::Named { name, .. } => self
                .struct_fields
                .get(name)?
                .iter()
                .position(|(candidate, _)| candidate == field)?,
            _ => return None,
        };
        self.value_layouts.field_offset(record, index).ok()
    }

    /// The `release` attribute of a write that displaces a heap value of type `ty`: its release
    /// encoding, or for WASM `release_ty`, the type whose release plan the emitter has.
    fn displaced_attr(&self, ty: &Ty) -> Option<(String, MlirAttr)> {
        if self.wasm {
            return avocet_mir::needs_rc(ty)
                .then(|| ("release_ty".into(), MlirAttr::Str(ty.to_string())));
        }
        let layout = release_layout(self.value_layouts, self.enum_defs, ty)?;
        Some(("release".into(), MlirAttr::Str(layout)))
    }

    /// The attributes a Map operation has for values of type `value`. WASM also needs the box
    /// of an optional result, and whether the values hold references.
    fn map_value_attrs(&self, value: &Ty) -> Option<Vec<(String, MlirAttr)>> {
        let (size, align, _) = map_descriptor_attrs(self.value_layouts, self.enum_defs, value)?;
        let mut attrs = map_value_layout_attrs(size, align, value);
        if self.wasm {
            let optional = Ty::Optional(Box::new(value.clone()));
            if !avocet_hir::is_niche_optional(&optional) {
                let box_size = self.value_layouts.tagged_box_size(&optional).ok()?;
                attrs.push(("box_size".into(), MlirAttr::Int(box_size as i64)));
            }
            attrs.push((
                "value_rc".into(),
                MlirAttr::Bool(avocet_mir::needs_rc(value)),
            ));
        }
        Some(attrs)
    }

    /// A Map value as MIR reads it: a narrow integer in a word by its signedness, as a list
    /// element is (`widen_int_types`), or for WASM at its width with its sign.
    fn read_map_value(
        &mut self,
        value: MlirValue,
        ty: MlirType,
        avo_ty: &Ty,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        if !matches!(ty, MlirType::I8 | MlirType::I16 | MlirType::I32) {
            return (value, ty);
        }
        match int_signed(avo_ty) {
            Some(signed) if !self.wasm => (
                self.coerce_int(value, &ty, &MlirType::I64, Some(signed), ops),
                MlirType::I64,
            ),
            Some(true) if ty != MlirType::I32 => {
                (self.normalize_wasm_signed_load(value, &ty, ops), ty)
            }
            _ => (value, ty),
        }
    }

    /// Releases the heap fields of the record `old` that `token` reuses and that the reusing
    /// `alloc_at` does not keep, as Cranelift's `DropReuse` does (Week 97). Without it, a
    /// unique record reused in place leaks the fields it held.
    fn release_reused_fields(
        &mut self,
        cfg: &MirCfgBody,
        token: &MirPlace,
        old: &MirPlace,
        ops: &mut Vec<MlirOp>,
    ) {
        let Some(record) = self.place_avo_ty(old) else {
            return;
        };
        let Ty::Named { name, .. } = &record else {
            return;
        };
        let (Some(names), Ok(types)) = (
            self.struct_fields.get(name),
            self.value_layouts.record_field_types(&record),
        ) else {
            return;
        };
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
                } if t == token => Some(preserved_fields),
                _ => None,
            })
            .flatten()
            .map(String::as_str)
            .collect();
        let mut fields = Vec::new();
        for (index, ((field, _), ty)) in names.iter().zip(&types).enumerate() {
            if !avocet_mir::needs_rc(ty) || preserved.contains(field.as_str()) {
                continue;
            }
            let release = if self.wasm {
                Some(ty.to_string())
            } else {
                release_layout(self.value_layouts, self.enum_defs, ty)
            };
            let (Ok(offset), Some(release)) =
                (self.value_layouts.field_offset(&record, index), release)
            else {
                return;
            };
            fields.push((offset, release));
        }
        if fields.is_empty() {
            return;
        }
        let (tok, tok_ty) = self.lower_place_read(token, ops);
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.reuse_release".to_string(),
            result: None,
            operands: vec![(tok, tok_ty)],
            attrs: vec![(
                "fields".to_string(),
                MlirAttr::Str(serde_json::to_string(&fields).unwrap_or_default()),
            )],
        });
    }

    fn record_layout_attrs(&self, record: &Ty) -> Vec<(String, MlirAttr)> {
        self.value_layouts
            .record_layout(record)
            .map_or_else(|_| Vec::new(), |layout| layout_attrs(&layout))
    }

    /// [`Self::record_layout_attrs`] with `field_offset_<i>` keyed by the position of each
    /// operand in `names`, which follows the literal, not the declaration order.
    fn operand_layout_attrs(&self, record: &Ty, names: &[String]) -> Vec<(String, MlirAttr)> {
        let mut attrs: Vec<(String, MlirAttr)> = self
            .record_layout_attrs(record)
            .into_iter()
            .filter(|(key, _)| !key.starts_with("field_offset_"))
            .collect();
        for (index, name) in names.iter().enumerate() {
            if let Some(offset) = self.field_offset(record, name) {
                attrs.push((
                    format!("field_offset_{index}"),
                    MlirAttr::Int(offset as i64),
                ));
            }
        }
        attrs
    }

    /// Whether a value of `ty` occupies no bytes (`()`), so no load or store may touch it.
    fn zero_sized(&self, ty: &Ty) -> bool {
        self.value_layouts
            .memory_layout(ty)
            .is_ok_and(|layout| layout.size == 0)
    }

    /// `field_size_<i>` = 0 for each operand in `names` that names a field of size 0. Such a
    /// field's offset may be the next field's or the record's size, so LLVM stores nothing.
    fn zero_sized_field_attrs(&self, record: &Ty, names: &[String]) -> Vec<(String, MlirAttr)> {
        names
            .iter()
            .enumerate()
            .filter(|(_, name)| {
                self.field_avo_ty(record, name)
                    .is_some_and(|ty| self.zero_sized(&ty))
            })
            .map(|(index, _)| (format!("field_size_{index}"), MlirAttr::Int(0)))
            .collect()
    }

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

    /// Avocet type of a place (`local`, `local.field`, `list[i]`), when statically known.
    fn place_avo_ty(&self, place: &MirPlace) -> Option<Ty> {
        match place {
            MirPlace::Local { id, .. } => self.avo_tys.get(&SlotKey::Local(id.0)).cloned(),
            MirPlace::Temp(t) => self.avo_tys.get(&SlotKey::Temp(t.0)).cloned(),
            MirPlace::ReturnSlot => Some(self.return_avo_ty.clone()),
            MirPlace::Field { base, field } => match self.place_avo_ty(base)? {
                // `std.arena.Id` fields (`index`, `generation`) are `u32`, and `Pool.len` is `i64`.
                Ty::Named { name, .. }
                    if name == "std.arena.Id"
                        && matches!(field.as_str(), "index" | "generation") =>
                {
                    Some(Ty::U32)
                }
                Ty::Named { name, .. } if name == "std.arena.Pool" && field == "len" => {
                    Some(Ty::I64)
                }
                // A field of a generic record has the type of this instance, not `T`.
                Ty::Named { name, args } if !args.is_empty() => {
                    self.field_avo_ty(&Ty::Named { name, args }, field)
                }
                Ty::Named { name, .. } => self
                    .struct_fields
                    .get(&name)?
                    .iter()
                    .find(|(n, _)| n == field)
                    .map(|(_, ty)| ty.clone()),
                Ty::Tuple(elems) if self.native_release || self.wasm => {
                    elems.get(field.parse::<usize>().ok()?).cloned()
                }
                // `s.len`, `xs.len`, `m.len`: the length reads below.
                Ty::Str | Ty::List(_) | Ty::Map { .. } if field == "len" => Some(Ty::I64),
                _ => None,
            },
            MirPlace::Index { base, .. } => match self.place_avo_ty(base)? {
                Ty::List(inner) => Some(*inner),
                Ty::Map { value, .. } => Some(*value),
                _ => None,
            },
        }
    }

    fn map_cursor(&self, place: &MirPlace) -> Option<MlirValue> {
        let MirPlace::Temp(id) = place else {
            return None;
        };
        self.map_cursors.get(&id.0).cloned()
    }

    fn map_cursor_arg(&self, arg: &MirCfgArg) -> Option<MlirValue> {
        let MirOperand::Place(place) = &arg.operand else {
            return None;
        };
        self.map_cursor(place)
    }

    fn map_cursor_index(&self, operand: &MirOperand) -> Option<MlirValue> {
        let MirOperand::Place(MirPlace::Index { base, .. }) = operand else {
            return None;
        };
        self.map_cursor(base)
    }

    fn lower_place_read(
        &mut self,
        place: &MirPlace,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        match place {
            MirPlace::Local { id, .. } => self.read_slot_key(SlotKey::Local(id.0), ops),
            MirPlace::Temp(t) => self.read_slot_key(SlotKey::Temp(t.0), ops),
            MirPlace::ReturnSlot => self.read_slot_key(SlotKey::ReturnSlot, ops),
            MirPlace::Field { base, field } => {
                if field == "len" && self.map_cursor(base).is_some() {
                    return self.lower_operand(&MirOperand::ConstInt("0".into()), ops);
                }
                let (base_v, base_ty) = self.lower_place_read(base, ops);
                if self.wasm
                    && self
                        .place_avo_ty(base)
                        .is_some_and(|ty| ty.named_type_name() == Some("std.arena.Id"))
                    && matches!(field.as_str(), "index" | "generation")
                {
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.arena_id_field".into(),
                        result: Some((res.clone(), MlirType::I32)),
                        operands: vec![(base_v, base_ty)],
                        attrs: vec![("field".into(), MlirAttr::Str(field.clone()))],
                    });
                    return (res, MlirType::I32);
                }
                if (self.wasm || self.native_release)
                    && field == "len"
                    && self
                        .place_avo_ty(base)
                        .is_some_and(|ty| ty.named_type_name() == Some("std.arena.Pool"))
                {
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.pool.len".into(),
                        result: Some((res.clone(), MlirType::I64)),
                        operands: vec![(base_v, base_ty)],
                        attrs: vec![],
                    });
                    return (res, MlirType::I64);
                }
                let res = self.fresh_val();
                // `id.index` / `id.generation`: the low word of an `Id<T>` packs
                // `(generation << 32) | index` (Week 97).
                if self.native_release
                    && matches!(field.as_str(), "index" | "generation")
                    && self
                        .place_avo_ty(base)
                        .is_some_and(|ty| ty.named_type_name() == Some("std.arena.Id"))
                {
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.id_part".to_string(),
                        result: Some((res.clone(), MlirType::I64)),
                        operands: vec![(base_v, base_ty)],
                        attrs: vec![("field".to_string(), MlirAttr::Str(field.clone()))],
                    });
                    return (res, MlirType::I64);
                }
                // A map's entry count (Week 97).
                if field == "len" && matches!(self.place_avo_ty(base), Some(Ty::Map { .. })) {
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_len".to_string(),
                        result: Some((res.clone(), MlirType::I64)),
                        operands: vec![(base_v, base_ty)],
                        attrs: vec![],
                    });
                    return (res, MlirType::I64);
                }
                if field == "len"
                    && matches!(
                        base_ty,
                        MlirType::TensorDyn(_)
                            | MlirType::MemRefDyn(_)
                            | MlirType::AvocetList
                            | MlirType::AvocetStr
                    )
                {
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.len".to_string(),
                        result: Some((res.clone(), MlirType::I64)),
                        operands: vec![(base_v, base_ty)],
                        attrs: vec![("base".to_string(), MlirAttr::Str(place_symbolic_name(base)))],
                    });
                    return (res, MlirType::I64);
                }
                let field_ty = self
                    .place_avo_ty(place)
                    .map_or(MlirType::I64, |t| ty_to_mlir(&t));
                // A field of size 0 (`()`) has no bytes to read.
                if self
                    .place_avo_ty(place)
                    .is_some_and(|ty| self.zero_sized(&ty))
                {
                    ops.push(MlirOp::ConstInt {
                        result: res.clone(),
                        value: 0,
                        ty: field_ty.clone(),
                    });
                    return (res, field_ty);
                }
                let mut attrs = Vec::new();
                if let Some(base_avo_ty) = self.place_avo_ty(base)
                    && let Some(offset) = self.field_offset(&base_avo_ty, field)
                {
                    attrs.push(("offset".to_string(), MlirAttr::Int(offset as i64)));
                }
                attrs.push(("field".to_string(), MlirAttr::Str(field.clone())));
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.field_get".to_string(),
                    result: Some((res.clone(), field_ty.clone())),
                    operands: vec![(base_v, base_ty)],
                    attrs,
                });
                // A narrow integer field reads into a word by its signedness, as a list
                // element does: native MIR computes with `i64` bindings (Week 96).
                if self.native_release
                    && matches!(field_ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
                    && let Some(signed) = self.place_avo_ty(place).and_then(|t| int_signed(&t))
                {
                    let wide = self.coerce_int(res, &field_ty, &MlirType::I64, Some(signed), ops);
                    return (wide, MlirType::I64);
                }
                if self.wasm
                    && matches!(field_ty, MlirType::I8 | MlirType::I16)
                    && self.place_avo_ty(place).as_ref().and_then(int_signed) == Some(true)
                {
                    let v = self.normalize_wasm_signed_load(res, &field_ty, ops);
                    return (v, field_ty);
                }
                (res, field_ty)
            }
            MirPlace::Index { base, index, site } => {
                if let Some(cursor) = self.map_cursor(base) {
                    let key_ty = self.place_avo_ty(place).expect("Map iteration key");
                    let ty = ty_to_mlir(&key_ty);
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_iter_key".into(),
                        result: Some((res.clone(), ty.clone())),
                        operands: vec![(cursor, MlirType::AvocetPtr)],
                        attrs: Vec::new(),
                    });
                    return (res, ty);
                }
                let (base_v, base_ty) = self.lower_place_read(base, ops);
                let (idx_v, idx_ty) = self.lower_operand(index, ops);
                let base_avo_ty = self.place_avo_ty(base);
                // Borrowed Map lookup for projections (`m[k].field`, `m[k].0`, `m[k].len`,
                // `m[k].name.len()`, `m[k][0]`): never clones or drops the entry (LLVM-1).
                if (self.native_release || self.wasm)
                    && let Some(Ty::Map { value, .. }) = &base_avo_ty
                    && let Some(attrs) = self.map_value_attrs(value)
                {
                    let res = self.fresh_val();
                    let val_mlir_ty = ty_to_mlir(value);
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_lookup_borrowed".to_string(),
                        result: Some((res.clone(), val_mlir_ty.clone())),
                        operands: vec![(base_v, base_ty), (idx_v, idx_ty)],
                        attrs,
                    });
                    return self.read_map_value(res, val_mlir_ty, value, ops);
                }
                // Emit an explicit check before each array/list load so range propagation can
                // prove and eliminate it when safe.
                ops.push(MlirOp::AvocetBoundsCheck {
                    site: Some(*site),
                    base: base_v.clone(),
                    base_ty: base_ty.clone(),
                    base_name: place_symbolic_name(base),
                    index: idx_v.clone(),
                    index_ty: idx_ty.clone(),
                    index_name: operand_symbolic_name(index),
                });
                let elem_avo_ty = base_avo_ty.as_ref().and_then(|ty| match ty {
                    Ty::List(element) => Some(element.as_ref()),
                    _ => None,
                });
                let elem_ty = match &base_ty {
                    MlirType::TensorDyn(inner) | MlirType::MemRefDyn(inner) => {
                        inner.as_ref().clone()
                    }
                    MlirType::AvocetList => elem_avo_ty.map_or(MlirType::I64, ty_to_mlir),
                    _ => MlirType::I64,
                };
                let attrs = elem_avo_ty
                    .and_then(|ty| self.value_layouts.memory_layout(ty).ok())
                    .map(|layout| {
                        vec![
                            ("elem_size".to_string(), MlirAttr::Int(layout.size as i64)),
                            ("stride".to_string(), MlirAttr::Int(layout.stride as i64)),
                        ]
                    })
                    .unwrap_or_default();
                let res = self.fresh_val();
                // An element of size 0 (`()`) has no bytes to read: after the bounds check its
                // value is the type's only value.
                if elem_avo_ty
                    .and_then(|ty| self.value_layouts.memory_layout(ty).ok())
                    .is_some_and(|layout| layout.size == 0)
                {
                    ops.push(MlirOp::ConstInt {
                        result: res.clone(),
                        value: 0,
                        ty: elem_ty.clone(),
                    });
                    return (res, elem_ty);
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.index_get".to_string(),
                    result: Some((res.clone(), elem_ty.clone())),
                    operands: vec![(base_v, base_ty), (idx_v, idx_ty)],
                    attrs: [
                        attrs,
                        vec![("base".to_string(), MlirAttr::Str(place_symbolic_name(base)))],
                    ]
                    .concat(),
                });
                // Native MIR widens every narrow integer binding to `i64`
                // (`widen_int_types`) and keeps only list elements narrow, so the element
                // read sign- or zero-extends it into a word, as Cranelift's does (Week 95).
                if self.native_release
                    && matches!(elem_ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
                    && let Some(signed) = elem_avo_ty.and_then(int_signed)
                {
                    let wide = self.coerce_int(res, &elem_ty, &MlirType::I64, Some(signed), ops);
                    return (wide, MlirType::I64);
                }
                if self.wasm
                    && matches!(elem_ty, MlirType::I8 | MlirType::I16)
                    && elem_avo_ty.and_then(int_signed) == Some(true)
                {
                    let v = self.normalize_wasm_signed_load(res, &elem_ty, ops);
                    return (v, elem_ty);
                }
                (res, elem_ty)
            }
        }
    }

    fn read_slot_key(&mut self, key: SlotKey, ops: &mut Vec<MlirOp>) -> (MlirValue, MlirType) {
        if let Some((slot_ptr, ty)) = self.slotted.get(&key).cloned() {
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.load".to_string(),
                result: Some((res.clone(), ty.clone())),
                operands: vec![(slot_ptr, MlirType::AvocetPtr)],
                attrs: Vec::new(),
            });
            if let SlotKey::Local(id) = key
                && self.addr_of_locals.contains(&id)
                && let Some(original @ (Ty::I8 | Ty::I16 | Ty::I32 | Ty::U8 | Ty::U16 | Ty::U32)) =
                    self.avo_tys.get(&key).cloned()
            {
                let narrow_ty = ty_to_mlir(&original);
                let narrow = self.coerce_type(res, &MlirType::I64, &narrow_ty, ops);
                let word = self.coerce_int(
                    narrow,
                    &narrow_ty,
                    &MlirType::I64,
                    int_signed(&original),
                    ops,
                );
                return (word, MlirType::I64);
            }
            if self.wasm
                && matches!(ty, MlirType::I8 | MlirType::I16)
                && match key {
                    SlotKey::ReturnSlot => int_signed(&self.return_avo_ty),
                    _ => self.avo_tys.get(&key).and_then(int_signed),
                } == Some(true)
            {
                let v = self.normalize_wasm_signed_load(res, &ty, ops);
                return (v, ty);
            }
            return (res, ty);
        }
        if let Some(pair) = self.direct_ssa.get(&key).cloned() {
            return pair;
        }
        let ty = self.slot_ty(key);
        let val = self.emit_default_value(&ty, ops);
        (val, ty)
    }

    fn write_place(
        &mut self,
        place: &MirPlace,
        val: MlirValue,
        val_ty: MlirType,
        ops: &mut Vec<MlirOp>,
    ) {
        self.write_place_with(place, val, val_ty, Displaced::Unknown, ops);
    }

    fn emit_value_drop(&self, value: MlirValue, mty: MlirType, ty: &Ty, ops: &mut Vec<MlirOp>) {
        if self.native_release
            && let Some(layout) = release_layout(self.value_layouts, self.enum_defs, ty)
            // A list of plain words whose element is a pointer (`[ffi.Ptr<T>]`) has
            // the MLIR type of a list of boxes, which only its layout tells apart.
            && (!matches!(layout.as_str(), "w" | "s" | "l")
                || (layout == "l" && ty_to_mlir(ty) == MlirType::AvocetList))
        {
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.drop_value".to_string(),
                result: None,
                operands: vec![(value, mty)],
                attrs: vec![
                    ("layout".to_string(), MlirAttr::Str(layout)),
                    ("ty".to_string(), MlirAttr::Str(ty.to_string())),
                ],
            });
        } else {
            let layout = self.value_layouts.record_layout(ty).ok();
            ops.push(MlirOp::AvocetDrop {
                value,
                ty: mty,
                avocet_ty: ty.to_string(),
                payload_size: layout.as_ref().map_or(0, |layout| layout.size),
                payload_align: layout.as_ref().map_or(0, |layout| layout.align),
            });
        }
    }

    /// [`Self::write_place`], saying what becomes of the value a heap field holds.
    fn write_place_with(
        &mut self,
        place: &MirPlace,
        val: MlirValue,
        val_ty: MlirType,
        displaced: Displaced,
        ops: &mut Vec<MlirOp>,
    ) {
        // The stored value has the place's Avocet type, so its signedness widens it.
        let signed = self.place_avo_ty(place).and_then(|ty| int_signed(&ty));
        match place {
            MirPlace::Local { id, .. } => {
                let displaced_old = ((self.native_release || self.wasm)
                    && matches!(displaced, Displaced::Release)
                    && self.mut_heap_params.contains(&id.0))
                .then(|| {
                    let avo_ty = self.avo_tys.get(&SlotKey::Local(id.0)).cloned();
                    let old = self.read_slot_key(SlotKey::Local(id.0), ops);
                    (old, avo_ty)
                });
                self.write_slot_key(SlotKey::Local(id.0), val, val_ty, signed, ops);
                if let Some(((old_v, old_ty), Some(avo_ty))) = displaced_old {
                    self.emit_value_drop(old_v, old_ty, &avo_ty, ops);
                }
            }
            MirPlace::Temp(t) => self.write_slot_key(SlotKey::Temp(t.0), val, val_ty, signed, ops),
            MirPlace::ReturnSlot => {
                self.write_slot_key(SlotKey::ReturnSlot, val, val_ty, signed, ops)
            }
            MirPlace::Field { base, field } => {
                // A field of size 0 (`()`) has no bytes to write.
                if self
                    .place_avo_ty(base)
                    .and_then(|record| self.field_avo_ty(&record, field))
                    .is_some_and(|ty| self.zero_sized(&ty))
                {
                    return;
                }
                let (base_v, base_ty) = self.lower_place_read(base, ops);
                let mut attrs = vec![("field".to_string(), MlirAttr::Str(field.clone()))];
                if let Some(base_avo_ty) = self.place_avo_ty(base)
                    && let Some(offset) = self.field_offset(&base_avo_ty, field)
                {
                    attrs.push(("offset".to_string(), MlirAttr::Int(offset as i64)));
                }
                // A heap field takes the owned value and releases the one it displaces
                // (Week 97), as Cranelift's native path does.
                if (self.native_release || self.wasm)
                    && let Some(base_avo_ty) = self.place_avo_ty(base)
                    && let Some(field_ty) = self.field_avo_ty(&base_avo_ty, field)
                    && avocet_mir::needs_rc(&field_ty)
                {
                    match displaced {
                        Displaced::Release => attrs.extend(self.displaced_attr(&field_ty)),
                        Displaced::Kept => {
                            attrs.push(("writeback".to_string(), MlirAttr::Bool(true)));
                        }
                        Displaced::Unknown => {}
                    }
                }
                let (val, val_ty) = match self.place_avo_ty(base) {
                    Some(base_avo_ty) => {
                        self.coerce_to_field(&base_avo_ty, field, val, val_ty, ops)
                    }
                    None => (val, val_ty),
                };
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.field_set".to_string(),
                    result: None,
                    operands: vec![(base_v, base_ty), (val, val_ty)],
                    attrs,
                });
            }
            // `m[k] = v`: the map takes the owned value and a reference to the key, as
            // Cranelift's native path inserts it (Week 97).
            MirPlace::Index { base, index, .. }
                if (self.native_release || self.wasm)
                    && matches!(self.place_avo_ty(base), Some(Ty::Map { .. })) =>
            {
                let (map_v, map_ty) = self.lower_place_read(base, ops);
                let key = self.lower_operand(index, ops);
                let key_str = key.1 == MlirType::AvocetStr;
                let mut attrs = vec![("key_str".to_string(), MlirAttr::Bool(key_str))];
                let (val, val_ty) = match self.place_avo_ty(base) {
                    Some(Ty::Map { value, .. }) => {
                        if let Some(value_attrs) = self.map_value_attrs(&value) {
                            attrs.extend(value_attrs);
                            let expected_ty = ty_to_mlir(&value);
                            let coerced = self.coerce_type(val, &val_ty, &expected_ty, ops);
                            (coerced, expected_ty)
                        } else {
                            (val, val_ty)
                        }
                    }
                    _ => (val, val_ty),
                };
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.map_insert".to_string(),
                    result: None,
                    operands: vec![(map_v, map_ty), key, (val, val_ty)],
                    attrs,
                });
            }
            MirPlace::Index { base, index, site } => {
                let (base_v, base_ty) = self.lower_place_read(base, ops);
                let (idx_v, idx_ty) = self.lower_operand(index, ops);
                let (val, val_ty) = match self.place_avo_ty(base) {
                    Some(Ty::List(element)) => {
                        let expected_ty = ty_to_mlir(&element);
                        let value = self.coerce_type(val, &val_ty, &expected_ty, ops);
                        (value, expected_ty)
                    }
                    _ => (val, val_ty),
                };
                let attrs = self
                    .place_avo_ty(base)
                    .and_then(|ty| match ty {
                        Ty::List(element) => self.value_layouts.memory_layout(&element).ok(),
                        _ => None,
                    })
                    .map(|layout| {
                        vec![
                            ("elem_size".to_string(), MlirAttr::Int(layout.size as i64)),
                            ("stride".to_string(), MlirAttr::Int(layout.stride as i64)),
                        ]
                    })
                    .unwrap_or_default();
                // A heap element is replaced as a heap field is (Week 97).
                let mut attrs = attrs;
                if (self.native_release || self.wasm)
                    && let Some(Ty::List(element)) = self.place_avo_ty(base)
                    // An `ffi.Ptr<T>` is stored like a heap value and releases nothing (`w`).
                    && (avocet_mir::needs_rc(&element)
                        || ty_to_mlir(&element) == MlirType::AvocetObj)
                {
                    match displaced {
                        Displaced::Release => attrs.extend(self.displaced_attr(&element)),
                        Displaced::Kept => {
                            attrs.push(("writeback".to_string(), MlirAttr::Bool(true)));
                        }
                        Displaced::Unknown => {}
                    }
                }
                ops.push(MlirOp::AvocetBoundsCheck {
                    site: Some(*site),
                    base: base_v.clone(),
                    base_ty: base_ty.clone(),
                    base_name: place_symbolic_name(base),
                    index: idx_v.clone(),
                    index_ty: idx_ty.clone(),
                    index_name: operand_symbolic_name(index),
                });
                // An element of size 0 (`()`) has no bytes to write.
                if self
                    .place_avo_ty(base)
                    .and_then(|ty| match ty {
                        Ty::List(element) => self.value_layouts.memory_layout(&element).ok(),
                        _ => None,
                    })
                    .is_some_and(|layout| layout.size == 0)
                {
                    return;
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.index_set".to_string(),
                    result: None,
                    operands: vec![(base_v, base_ty), (idx_v, idx_ty), (val, val_ty)],
                    attrs: [
                        attrs,
                        vec![("base".to_string(), MlirAttr::Str(place_symbolic_name(base)))],
                    ]
                    .concat(),
                });
            }
        }
    }

    fn write_slot_key(
        &mut self,
        key: SlotKey,
        val: MlirValue,
        val_ty: MlirType,
        signed: Option<bool>,
        ops: &mut Vec<MlirOp>,
    ) {
        if let Some((slot_ptr, slot_ty)) = self.slotted.get(&key).cloned() {
            let store_val = self.coerce_int(val, &val_ty, &slot_ty, signed, ops);
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.store".to_string(),
                result: None,
                operands: vec![(store_val, slot_ty), (slot_ptr, MlirType::AvocetPtr)],
                attrs: Vec::new(),
            });
        } else {
            self.direct_ssa.insert(key, (val, val_ty));
        }
    }

    fn coerce_type(
        &mut self,
        val: MlirValue,
        from: &MlirType,
        to: &MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> MlirValue {
        if from == to {
            return val;
        }
        let res = self.fresh_val();
        // The only object value an `Id<T>?` slot or field takes is `none`, its zero handle
        // (Week 97): a pointer-wide `none` would leave the high word unset.
        if (self.native_release || self.wasm)
            && *to == MlirType::I128
            && *from == MlirType::AvocetObj
        {
            ops.push(MlirOp::ConstInt {
                result: res.clone(),
                value: 0,
                ty: MlirType::I128,
            });
            return res;
        }
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.cast".to_string(),
            result: Some((res.clone(), to.clone())),
            operands: vec![(val, from.clone())],
            attrs: Vec::new(),
        });
        res
    }

    /// `value` stored where a `target` goes: a literal `none`, which lowers to a null object,
    /// becomes the two-word zero handle of an `Id<T>?` in native Release and WASM.
    fn coerce_none(
        &mut self,
        target: &MlirType,
        value: MlirValue,
        ty: MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        if (self.native_release || self.wasm)
            && *target == MlirType::I128
            && ty == MlirType::AvocetObj
        {
            let value = self.coerce_type(value, &ty, target, ops);
            return (value, MlirType::I128);
        }
        (value, ty)
    }

    /// The type of `field` of a value of type `record`, with its type arguments applied.
    fn field_avo_ty(&self, record: &Ty, field: &str) -> Option<Ty> {
        let index = match record {
            Ty::Tuple(_) => field.parse::<usize>().ok()?,
            Ty::Named { name, .. } => self
                .struct_fields
                .get(name)?
                .iter()
                .position(|(n, _)| n == field)?,
            _ => return None,
        };
        self.value_layouts
            .record_field_types(record)
            .ok()?
            .into_iter()
            .nth(index)
    }

    /// A native Release field value converted to the scalar type of field `name` of
    /// `record_ty`, which LLVM stores at its own width: an `i64` or `f64` constant for an
    /// `i32` or `f32` field would overwrite the next field (Week 96).
    fn coerce_to_field(
        &mut self,
        record_ty: &Ty,
        name: &str,
        value: MlirValue,
        ty: MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let field = match record_ty {
            Ty::Named { name: record, .. } => self
                .struct_fields
                .get(record)
                .and_then(|fields| fields.iter().find(|(n, _)| n == name))
                .map(|(_, t)| ty_to_mlir(t)),
            Ty::Tuple(elems) => name
                .parse::<usize>()
                .ok()
                .and_then(|idx| elems.get(idx))
                .map(ty_to_mlir),
            _ => None,
        };
        match field {
            Some(
                to @ (MlirType::I1
                | MlirType::I8
                | MlirType::I16
                | MlirType::I32
                | MlirType::I64
                | MlirType::F32
                | MlirType::F64),
            ) if self.native_release
                && to != ty
                && matches!(
                    ty,
                    MlirType::I1
                        | MlirType::I8
                        | MlirType::I16
                        | MlirType::I32
                        | MlirType::I64
                        | MlirType::F32
                        | MlirType::F64
                ) =>
            {
                let v = self.coerce_type(value, &ty, &to, ops);
                (v, to)
            }
            // `none` for an `Id<T>?` field (Week 97).
            Some(MlirType::I128)
                if (self.native_release || self.wasm) && ty == MlirType::AvocetObj =>
            {
                let v = self.coerce_type(value, &ty, &MlirType::I128, ops);
                (v, MlirType::I128)
            }
            _ => (value, ty),
        }
    }

    /// [`Self::coerce_type`] for an integer whose signedness may be known: the cast records it
    /// as `signed`, which a widening cast needs.
    fn coerce_int(
        &mut self,
        val: MlirValue,
        from: &MlirType,
        to: &MlirType,
        signed: Option<bool>,
        ops: &mut Vec<MlirOp>,
    ) -> MlirValue {
        if from == to {
            return val;
        }
        let res = self.coerce_type(val, from, to, ops);
        if let (Some(signed), Some(MlirOp::AvocetGeneric { op_name, attrs, .. })) =
            (signed, ops.last_mut())
            && op_name == "avocet.cast"
        {
            attrs.push(("signed".to_string(), MlirAttr::Bool(signed)));
        }
        res
    }

    /// Whether an integer operand is signed, when its type is known.
    fn operand_signed(&self, op: &MirOperand) -> Option<bool> {
        match op {
            MirOperand::ConstInt(_) => Some(true),
            MirOperand::ConstU64(_) => Some(false),
            MirOperand::Place(place) => self.place_avo_ty(place).and_then(|ty| int_signed(&ty)),
            _ => None,
        }
    }

    fn lower_operand(&mut self, op: &MirOperand, ops: &mut Vec<MlirOp>) -> (MlirValue, MlirType) {
        self.lower_typed_operand(op, None, ops)
    }

    fn lower_typed_operand(
        &mut self,
        op: &MirOperand,
        expected: Option<&MlirType>,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        match op {
            MirOperand::Place(place) => self.lower_place_read(place, ops),
            MirOperand::ConstInt(raw) | MirOperand::ConstU64(raw) => {
                let cleaned: String = raw.chars().filter(|&c| c != '_').collect();
                let v = literal_word(&cleaned);
                let res = self.fresh_val();
                ops.push(MlirOp::ConstInt {
                    result: res.clone(),
                    value: v,
                    ty: MlirType::I64,
                });
                (res, MlirType::I64)
            }
            MirOperand::ConstFloat(raw) | MirOperand::ConstFloat32(raw) => {
                let res = self.fresh_val();
                let ty = if matches!(op, MirOperand::ConstFloat32(_)) {
                    MlirType::F32
                } else {
                    MlirType::F64
                };
                ops.push(MlirOp::ConstFloat {
                    result: res.clone(),
                    raw: raw.clone(),
                    ty: ty.clone(),
                });
                (res, ty)
            }
            MirOperand::ConstBool(b) => {
                let res = self.fresh_val();
                ops.push(MlirOp::ConstBool {
                    result: res.clone(),
                    value: *b,
                });
                (res, MlirType::I1)
            }
            MirOperand::ConstStr(s) => {
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.const_str".to_string(),
                    result: Some((res.clone(), MlirType::AvocetStr)),
                    operands: Vec::new(),
                    attrs: vec![("value".to_string(), MlirAttr::Str(s.clone()))],
                });
                (res, MlirType::AvocetStr)
            }
            MirOperand::ConstNone => {
                let res = self.fresh_val();
                let ty = expected.cloned().unwrap_or(MlirType::AvocetObj);
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.const_none".to_string(),
                    result: Some((res.clone(), ty.clone())),
                    operands: Vec::new(),
                    attrs: Vec::new(),
                });
                (res, ty)
            }
            MirOperand::ConstUnit => {
                let res = self.fresh_val();
                ops.push(MlirOp::ConstInt {
                    result: res.clone(),
                    value: 0,
                    ty: MlirType::I64,
                });
                (res, MlirType::I64)
            }
            MirOperand::ConstRef { name, decl_span } => {
                if let Some(literal) = find_const(self.const_literals, name, *decl_span) {
                    return self.lower_typed_operand(&literal.clone(), expected, ops);
                }
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.const_ref".to_string(),
                    result: Some((res.clone(), MlirType::I64)),
                    operands: Vec::new(),
                    attrs: vec![("name".to_string(), MlirAttr::Str(name.clone()))],
                });
                (res, MlirType::I64)
            }
            MirOperand::FnRef { name, .. } => {
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.fn_ref".to_string(),
                    result: Some((res.clone(), MlirType::AvocetPtr)),
                    operands: Vec::new(),
                    attrs: vec![("callee".to_string(), MlirAttr::Str(name.clone()))],
                });
                (res, MlirType::AvocetPtr)
            }
            MirOperand::EnumVariant { name, .. } => {
                let res = self.fresh_val();
                let mut attrs = vec![("variant".to_string(), MlirAttr::Str(name.clone()))];
                // Native Release builds the box as Cranelift does: `avocet_tagged_alloc(tag, 0)`.
                if self.native_release
                    && let Some((tag, _)) = self.native_enum_variant(name, 0, None)
                {
                    attrs.push(("tag".to_string(), MlirAttr::Int(tag)));
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.enum_variant".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands: Vec::new(),
                    attrs,
                });
                (res, MlirType::AvocetObj)
            }
        }
    }

    fn emit_promote_plan_node(
        &mut self,
        plan: &avocet_mir::ReleasePlan,
        node_id: avocet_mir::ReleaseId,
        val: MlirValue,
        mty: MlirType,
        promote_fn: &str,
        ops: &mut Vec<MlirOp>,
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
                let null = self.fresh_val();
                ops.push(MlirOp::ConstInt {
                    result: null.clone(),
                    value: 0,
                    ty: MlirType::I64,
                });
                let _ = self.emit_rt_call_op(
                    "avocet_promote_list",
                    vec![(val, mty), (null, MlirType::I64)],
                    Some(MlirType::I64),
                    false,
                    ops,
                );
            }
            ReleaseClass::Product { fields } => {
                ops.push(MlirOp::AvocetPromoteAtomic {
                    value: val.clone(),
                    ty: mty.clone(),
                    promote_fn: promote_fn.to_string(),
                });
                for &(offset, child) in fields {
                    if !matches!(plan.nodes[child].release, ReleaseClass::Trivial) {
                        let child_ty = ty_to_mlir(&plan.nodes[child].ty);
                        let child_val = self.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.field_get".to_string(),
                            result: Some((child_val.clone(), child_ty.clone())),
                            operands: vec![(val.clone(), mty.clone())],
                            attrs: vec![("offset".to_string(), MlirAttr::Int(offset as i64))],
                        });
                        self.emit_promote_plan_node(
                            plan, child, child_val, child_ty, promote_fn, ops,
                        );
                    }
                }
            }
            _ => {
                ops.push(MlirOp::AvocetPromoteAtomic {
                    value: val,
                    ty: mty,
                    promote_fn: promote_fn.to_string(),
                });
            }
        }
    }

    fn emit_rt_call_op(
        &mut self,
        symbol: &str,
        operands: Vec<(MlirValue, MlirType)>,
        ret_ty: Option<MlirType>,
        dup_elements: bool,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let mut attrs = vec![("symbol".to_string(), MlirAttr::Str(symbol.to_string()))];
        if dup_elements {
            attrs.push(("dup_elements".to_string(), MlirAttr::Bool(true)));
        }
        if let Some(ty) = ret_ty {
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.rt_call".to_string(),
                result: Some((res.clone(), ty.clone())),
                operands,
                attrs,
            });
            (res, ty)
        } else {
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.rt_call".to_string(),
                result: None,
                operands,
                attrs,
            });
            let zero = self.emit_default_value(&MlirType::I64, ops);
            (zero, MlirType::I64)
        }
    }

    fn json_type_layout(
        &self,
        ty: &Ty,
        active: &mut Vec<String>,
    ) -> Option<avocet_rt::json::JsonType> {
        use avocet_rt::json::JsonType;
        let map_val_ok = |v: &Ty| {
            matches!(
                v,
                Ty::Str | Ty::I64 | Ty::U64 | Ty::Bool | Ty::F64 | Ty::F32 | Ty::Unit
            ) || matches!(v, Ty::List(elem) if **elem == Ty::Str || !avocet_mir::needs_rc(elem))
                || matches!(v, Ty::Map { key, .. } if avocet_mir::map_value::is_supported_map_key(key))
        };
        Some(match ty {
            Ty::Unit => JsonType::Unit,
            Ty::Bool => JsonType::Bool,
            Ty::I8 => JsonType::Signed(8),
            Ty::I16 => JsonType::Signed(16),
            Ty::I32 => JsonType::Signed(32),
            Ty::I64 => JsonType::Signed(64),
            Ty::U8 => JsonType::Unsigned(8),
            Ty::U16 => JsonType::Unsigned(16),
            Ty::U32 => JsonType::Unsigned(32),
            Ty::U64 => JsonType::Unsigned(64),
            Ty::F32 => JsonType::F32,
            Ty::F64 => JsonType::F64,
            Ty::Str => JsonType::String,
            Ty::List(elem) => JsonType::List(Box::new(self.json_type_layout(elem, active)?)),
            Ty::Optional(elem) if !matches!(**elem, Ty::Optional(_) | Ty::Unit) => {
                JsonType::Optional(Box::new(self.json_type_layout(elem, active)?))
            }
            Ty::Tuple(elems) if elems.is_empty() => JsonType::Unit,
            Ty::Tuple(elems) => JsonType::Tuple(
                elems
                    .iter()
                    .map(|elem| self.json_type_layout(elem, active))
                    .collect::<Option<Vec<_>>>()?,
            ),
            Ty::Map { key, value } if **key == Ty::Str && map_val_ok(value) => {
                JsonType::Map(Box::new(self.json_type_layout(value, active)?))
            }
            Ty::Named { name, args } if args.is_empty() && !active.contains(name) => {
                let fields_def = self.struct_fields.get(name)?;
                active.push(name.clone());
                let fields = fields_def
                    .iter()
                    .map(|(fname, fty)| Some((fname.clone(), self.json_type_layout(fty, active)?)))
                    .collect::<Option<Vec<_>>>()?;
                active.pop();
                JsonType::Record(fields)
            }
            _ => return None,
        })
    }

    fn lower_native_sync_call(
        &mut self,
        callee: &str,
        args: &[avocet_mir::MirCfgArg],
        expected_ty: Option<&MlirType>,
        expected_avo_ty: Option<&Ty>,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        const NANOS_PER_SEC: i64 = 1_000_000_000;
        const DURATION: &str = "std.time.Duration";
        const INSTANT: &str = "std.time.Instant";

        // 0. Structured concurrency & async task runtime calls (`0.1.7-w9`, ADR-0026).
        if callee == "task.is_cancelled" && args.is_empty() {
            return Some(self.emit_rt_call_op(
                "avocet_task_current_cancelled",
                Vec::new(),
                Some(MlirType::I1),
                false,
                ops,
            ));
        }
        if callee == "task.__cancel"
            && let [scope] = args
            && !scope.pass_by_mut
        {
            let scope = self.lower_operand(&scope.operand, ops);
            return Some(self.emit_rt_call_op(
                "avocet_task_scope_cancel",
                vec![scope],
                None,
                false,
                ops,
            ));
        }
        if callee == "task.__await"
            && let [handle] = args
            && !handle.pass_by_mut
        {
            let handle = self.lower_operand(&handle.operand, ops);
            let res_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
            let dup_result = expected_avo_ty.is_some_and(avocet_mir::needs_rc);
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.task_await".to_string(),
                result: Some((res.clone(), res_ty.clone())),
                operands: vec![handle],
                attrs: vec![("dup_result".to_string(), MlirAttr::Bool(dup_result))],
            });
            return Some((res, res_ty));
        }
        if let Some((kind, target)) = callee
            .strip_prefix("task.__")
            .and_then(|rest| rest.split_once('$'))
            && !args.iter().any(|a| a.pass_by_mut)
            && self.fn_ret_tys.contains_key(target)
        {
            if kind == "scope" {
                let scope = self.emit_rt_call_op(
                    "avocet_task_scope_enter",
                    Vec::new(),
                    Some(MlirType::AvocetObj),
                    false,
                    ops,
                );
                let mut call_args = Vec::with_capacity(args.len() + 1);
                call_args.push(scope.clone());
                call_args.extend(args.iter().map(|a| self.lower_operand(&a.operand, ops)));
                let target_ret = self.fn_ret_tys.get(target).cloned().flatten();
                let res = target_ret.as_ref().map(|ty| (self.fresh_val(), ty.clone()));
                ops.push(MlirOp::FuncCall {
                    result: res.clone(),
                    callee: target.to_string(),
                    args: call_args,
                });
                let trap = self.emit_rt_call_op(
                    "avocet_task_scope_close",
                    vec![scope],
                    Some(MlirType::I64),
                    false,
                    ops,
                );
                let _ =
                    self.emit_rt_call_op("avocet_task_restore_trap", vec![trap], None, false, ops);
                return Some(match res {
                    Some(pair) => pair,
                    None => (self.emit_default_value(&MlirType::I64, ops), MlirType::I64),
                });
            }
            if matches!(kind, "spawn" | "timeout")
                && let Some((first, captures)) = args.split_first()
            {
                let first_val = self.lower_operand(&first.operand, ops);
                let mut operands = Vec::with_capacity(args.len());
                operands.push(first_val);
                let mut capture_releases = Vec::with_capacity(captures.len());
                for cap in captures {
                    let (v, mty) = self.lower_operand(&cap.operand, ops);
                    let cap_ty = match &cap.operand {
                        MirOperand::Place(p) => self.place_avo_ty(p),
                        MirOperand::ConstInt(_) => Some(Ty::I64),
                        MirOperand::ConstU64(_) => Some(Ty::U64),
                        MirOperand::ConstFloat(_) => Some(Ty::F64),
                        MirOperand::ConstFloat32(_) => Some(Ty::F32),
                        MirOperand::ConstBool(_) => Some(Ty::Bool),
                        MirOperand::ConstStr(_) => Some(Ty::Str),
                        MirOperand::ConstUnit => Some(Ty::Unit),
                        _ => None,
                    };
                    if let Some(ref ty) = cap_ty
                        && avocet_mir::needs_rc(ty)
                    {
                        ops.push(MlirOp::AvocetDup {
                            value: v.clone(),
                            ty: mty.clone(),
                            avocet_ty: ty.to_string(),
                        });
                    }
                    let rel = cap_ty
                        .as_ref()
                        .and_then(|ty| release_layout(self.value_layouts, self.enum_defs, ty))
                        .unwrap_or_else(|| "w".to_string());
                    capture_releases.push(rel);
                    operands.push((v, mty));
                }
                let target_ret_ty = self.fn_ret_avo_tys.get(target).cloned().unwrap_or(Ty::Unit);
                let result_release =
                    release_layout(self.value_layouts, self.enum_defs, &target_ret_ty)
                        .unwrap_or_else(|| "w".to_string());
                let result_is_result = matches!(target_ret_ty, Ty::Result { .. });
                let dup_result = avocet_mir::needs_rc(&target_ret_ty);
                let timeout_variant = if kind == "timeout" {
                    match &target_ret_ty {
                        Ty::Result { err, .. } if **err != Ty::Str => {
                            let name = err.named_type_name()?;
                            let def = self.enum_defs.get(name)?;
                            def.variants.iter().enumerate().find_map(|(tag, variant)| {
                                (variant.name == "Timeout"
                                    && matches!(
                                        &variant.kind,
                                        avocet_hir::HirEnumVariantKind::Tuple(tys)
                                            if tys == &[Ty::Str]
                                    ))
                                .then_some(tag as i64)
                            })?
                        }
                        _ => -1,
                    }
                } else {
                    -1
                };
                let res_ty = if kind == "spawn" {
                    MlirType::AvocetTaskHandle
                } else {
                    expected_ty.cloned().unwrap_or(MlirType::AvocetObj)
                };
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: if kind == "spawn" {
                        "avocet.task_spawn".to_string()
                    } else {
                        "avocet.task_timeout".to_string()
                    },
                    result: Some((res.clone(), res_ty.clone())),
                    operands,
                    attrs: vec![
                        ("target".to_string(), MlirAttr::Str(target.to_string())),
                        ("result_release".to_string(), MlirAttr::Str(result_release)),
                        (
                            "capture_releases".to_string(),
                            MlirAttr::StrArray(capture_releases),
                        ),
                        (
                            "result_is_result".to_string(),
                            MlirAttr::Bool(result_is_result),
                        ),
                        ("dup_result".to_string(), MlirAttr::Bool(dup_result)),
                        (
                            "timeout_variant".to_string(),
                            MlirAttr::Int(timeout_variant),
                        ),
                    ],
                });
                return Some((res, res_ty));
            }
        }

        // 1. Typed JSON codec calls (`std.json.encode$...`, `std.json.decode$...`,
        //    `std.http.get_json$...`), matching Cranelift's `jit_json`.
        if let Some((base, encoded_ty)) = callee.split_once('$')
            && let Some((symbol, is_encode)) = match base {
                "std.json.encode" => Some(("avocet_json_encode", true)),
                "std.json.decode" => Some(("avocet_json_decode", false)),
                "std.http.get_json" => Some(("avocet_http_get_json", false)),
                _ => None,
            }
            && let [arg] = args
            && !arg.pass_by_mut
            && let Ok(ty) = serde_json::from_str::<Ty>(encoded_ty)
            && let Some(layout) = self.json_type_layout(&ty, &mut Vec::new())
        {
            let schema = layout.descriptor();
            let (mut val, mut val_ty) = self.lower_operand(&arg.operand, ops);
            if is_encode {
                if ty == Ty::F32 && val_ty == MlirType::F64 {
                    val = self.coerce_type(val, &val_ty, &MlirType::F32, ops);
                    val_ty = MlirType::F32;
                } else if ty == Ty::F64 && val_ty == MlirType::F32 {
                    val = self.coerce_type(val, &val_ty, &MlirType::F64, ops);
                    val_ty = MlirType::F64;
                }
            }
            let schema_val = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.const_str".to_string(),
                result: Some((schema_val.clone(), MlirType::AvocetStr)),
                operands: Vec::new(),
                attrs: vec![("value".to_string(), MlirAttr::Str(schema))],
            });
            let ret_ty = if is_encode {
                MlirType::AvocetStr
            } else {
                expected_ty.cloned().unwrap_or(MlirType::AvocetObj)
            };
            return Some(self.emit_rt_call_op(
                symbol,
                vec![(val, val_ty), (schema_val, MlirType::AvocetStr)],
                Some(ret_ty),
                false,
                ops,
            ));
        }

        // 2. `std.time.*` constructors, clock, and sleep (matching `jit_sys`).
        if let Some(op) = callee.strip_prefix("std.time.") {
            if args.iter().any(|a| a.pass_by_mut) {
                return None;
            }
            match (op, args) {
                ("now", []) => {
                    return Some(self.emit_rt_call_op(
                        "avocet_time_now_ns",
                        Vec::new(),
                        Some(MlirType::I64),
                        false,
                        ops,
                    ));
                }
                ("unix_ms", []) => {
                    return Some(self.emit_rt_call_op(
                        "avocet_time_unix_ms",
                        Vec::new(),
                        Some(MlirType::I64),
                        false,
                        ops,
                    ));
                }
                ("sleep", [dur]) => {
                    let d = self.lower_operand(&dur.operand, ops);
                    return Some(self.emit_rt_call_op(
                        "avocet_time_sleep_ns",
                        vec![d],
                        None,
                        false,
                        ops,
                    ));
                }
                ("sec" | "ms" | "us" | "ns", [n]) => {
                    let (v, ty) = self.lower_operand(&n.operand, ops);
                    let v = self.coerce_type(v, &ty, &MlirType::I64, ops);
                    let scale = match op {
                        "sec" => NANOS_PER_SEC,
                        "ms" => 1_000_000,
                        "us" => 1_000,
                        _ => 1,
                    };
                    if scale == 1 {
                        return Some((v, MlirType::I64));
                    }
                    let c = self.fresh_val();
                    ops.push(MlirOp::ConstInt {
                        result: c.clone(),
                        value: scale,
                        ty: MlirType::I64,
                    });
                    let res = self.fresh_val();
                    ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: ArithIntBinOp::MulI,
                        lhs: v,
                        rhs: c,
                        ty: MlirType::I64,
                    });
                    return Some((res, MlirType::I64));
                }
                ("secs_f64", [f]) => {
                    let (v, ty) = self.lower_operand(&f.operand, ops);
                    let v = self.coerce_type(v, &ty, &MlirType::F64, ops);
                    let scale = self.fresh_val();
                    ops.push(MlirOp::ConstFloat {
                        result: scale.clone(),
                        raw: "1000000000.0".to_string(),
                        ty: MlirType::F64,
                    });
                    let ns = self.fresh_val();
                    ops.push(MlirOp::ArithFloatBin {
                        result: ns.clone(),
                        op: ArithFloatBinOp::MulF,
                        lhs: v,
                        rhs: scale,
                        ty: MlirType::F64,
                    });
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.numeric_convert".to_string(),
                        result: Some((res.clone(), MlirType::I64)),
                        operands: vec![(ns, MlirType::F64)],
                        attrs: vec![("target".into(), MlirAttr::Type(MlirType::I64))],
                    });
                    return Some((res, MlirType::I64));
                }
                _ => {}
            }
        }

        // 3. Synchronous `std.*` runtime module calls backed by `avocet_rt::CORE_FNS`.
        for (module, prefix) in [
            ("std.fs.", "avocet_fs_"),
            ("std.url.", "avocet_url_"),
            ("std.mime.", "avocet_mime_"),
            ("std.path.", "avocet_path_"),
            ("std.env.", "avocet_env_"),
            ("std.io.", "avocet_io_"),
            ("std.process.", "avocet_process_"),
            ("std.net.", "avocet_net_"),
            ("std.http.", "avocet_http_"),
            ("std.db.", "avocet_db_"),
            ("std.tensor.", "avocet_tensor_"),
        ] {
            if let Some(name) = callee.strip_prefix(module)
                && !args.iter().any(|a| a.pass_by_mut)
                && let Some(idx) = avocet_rt::core_fn_index(&format!("{prefix}{name}"))
            {
                let desc = &avocet_rt::CORE_FNS[idx];
                if args.len() != desc.params.len() {
                    return None;
                }
                let lowered: Vec<(MlirValue, MlirType)> = args
                    .iter()
                    .map(|a| self.lower_operand(&a.operand, ops))
                    .collect();
                let ret_ty = desc.ret.map(|abi| {
                    expected_ty.cloned().unwrap_or(match abi {
                        avocet_rt::CoreAbi::I64 => MlirType::I64,
                        avocet_rt::CoreAbi::I32 => MlirType::I32,
                        avocet_rt::CoreAbi::F64 => MlirType::F64,
                    })
                });
                return Some(self.emit_rt_call_op(desc.name, lowered, ret_ty, false, ops));
            }
        }

        // 4. Built-in methods on locals, temps, and projected places:
        //    - Value formatting (`__fmt`, `__to_fixed`)
        //    - List runtime methods (`__reversed`, `__concat`, `__sorted_*`)
        //    - `std.time.Duration` and `std.time.Instant` methods
        if let Some((receiver, method, method_args)) =
            Self::wasm_method(&self.wasm_named_receivers, callee, args)
            && !method_args.iter().any(|a| a.pass_by_mut)
            && let Some(recv_ty) = self.place_avo_ty(&receiver)
        {
            // Formatting & float formatting methods.
            match (&recv_ty, method, method_args) {
                (Ty::I64 | Ty::I32 | Ty::I16 | Ty::I8, "__fmt", [spec]) => {
                    let recv = self.lower_place_read(&receiver, ops);
                    let spec = self.lower_operand(&spec.operand, ops);
                    return Some(self.emit_rt_call_op(
                        "avocet_fmt_i64",
                        vec![recv, spec],
                        Some(MlirType::AvocetStr),
                        false,
                        ops,
                    ));
                }
                (Ty::U64 | Ty::U32 | Ty::U16 | Ty::U8, "__fmt", [spec]) => {
                    let recv = self.lower_place_read(&receiver, ops);
                    let spec = self.lower_operand(&spec.operand, ops);
                    return Some(self.emit_rt_call_op(
                        "avocet_fmt_u64",
                        vec![recv, spec],
                        Some(MlirType::AvocetStr),
                        false,
                        ops,
                    ));
                }
                (Ty::F64 | Ty::F32, "__fmt", [spec]) => {
                    let recv = self.lower_place_read(&receiver, ops);
                    let spec = self.lower_operand(&spec.operand, ops);
                    return Some(self.emit_rt_call_op(
                        "avocet_fmt_f64",
                        vec![recv, spec],
                        Some(MlirType::AvocetStr),
                        false,
                        ops,
                    ));
                }
                (Ty::F64 | Ty::F32, "__to_fixed", [digits]) => {
                    let recv = self.lower_place_read(&receiver, ops);
                    let digits = self.lower_operand(&digits.operand, ops);
                    return Some(self.emit_rt_call_op(
                        "avocet_f64_to_fixed",
                        vec![recv, digits],
                        Some(MlirType::AvocetStr),
                        false,
                        ops,
                    ));
                }
                _ => {}
            }

            // List runtime methods (`__reversed`, `__concat`, `__sorted_*`).
            if let Ty::List(elem) = &recv_ty {
                let dup_elements = avocet_mir::needs_rc(elem);
                let matched = match (method, method_args, elem.as_ref()) {
                    ("__reversed", [], _) => Some(("avocet_list_reversed", dup_elements)),
                    ("__concat", [_], _) => Some(("avocet_list_concat", dup_elements)),
                    ("__sorted_i64", [], Ty::I64) => Some(("avocet_list_sorted_i64", false)),
                    ("__sorted_u64", [], Ty::U64) => Some(("avocet_list_sorted_u64", false)),
                    ("__sorted_f64", [], Ty::F64) => Some(("avocet_list_sorted_f64", false)),
                    ("__sorted_str", [], Ty::Str) => Some(("avocet_list_sorted_str", true)),
                    _ => None,
                };
                if let Some((symbol, dup)) = matched {
                    let (list_v, list_ty) = self.lower_place_read(&receiver, ops);
                    let mut operands = vec![(list_v, list_ty.clone())];
                    operands.extend(
                        method_args
                            .iter()
                            .map(|a| self.lower_operand(&a.operand, ops)),
                    );
                    let ret_ty = expected_ty.cloned().unwrap_or(list_ty);
                    return Some(self.emit_rt_call_op(symbol, operands, Some(ret_ty), dup, ops));
                }
            }

            // `std.time.Duration` and `std.time.Instant` methods.
            if let Ty::Named {
                name,
                args: type_args,
            } = &recv_ty
                && type_args.is_empty()
                && (name == DURATION || name == INSTANT)
            {
                let is_duration = name == DURATION;
                let (recv_v, recv_mlir_ty) = self.lower_place_read(&receiver, ops);
                let d = self.coerce_type(recv_v, &recv_mlir_ty, &MlirType::I64, ops);
                match (is_duration, method, method_args) {
                    (true, "as_nanos", []) => return Some((d, MlirType::I64)),
                    (true, "as_micros" | "as_millis" | "as_secs", []) => {
                        let unit = match method {
                            "as_micros" => 1_000,
                            "as_millis" => 1_000_000,
                            _ => NANOS_PER_SEC,
                        };
                        let c = self.fresh_val();
                        ops.push(MlirOp::ConstInt {
                            result: c.clone(),
                            value: unit,
                            ty: MlirType::I64,
                        });
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::DivSI,
                            lhs: d,
                            rhs: c,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    (true, "as_secs_f64", []) => {
                        let f = self.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.numeric_convert".to_string(),
                            result: Some((f.clone(), MlirType::F64)),
                            operands: vec![(d, MlirType::I64)],
                            attrs: vec![("target".into(), MlirAttr::Type(MlirType::F64))],
                        });
                        let scale = self.fresh_val();
                        ops.push(MlirOp::ConstFloat {
                            result: scale.clone(),
                            raw: "1000000000.0".to_string(),
                            ty: MlirType::F64,
                        });
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithFloatBin {
                            result: res.clone(),
                            op: ArithFloatBinOp::DivF,
                            lhs: f,
                            rhs: scale,
                            ty: MlirType::F64,
                        });
                        return Some((res, MlirType::F64));
                    }
                    (true, "mul", [rhs]) => {
                        let (r, rty) = self.lower_operand(&rhs.operand, ops);
                        let r = self.coerce_type(r, &rty, &MlirType::I64, ops);
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::MulI,
                            lhs: d,
                            rhs: r,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    (true, "div", [rhs]) => {
                        let (r, rty) = self.lower_operand(&rhs.operand, ops);
                        let r = self.coerce_type(r, &rty, &MlirType::I64, ops);
                        return Some(self.lower_binop(
                            BinaryOp::Div,
                            (d, MlirType::I64),
                            (r, MlirType::I64),
                            [Some(true), Some(true)],
                            ops,
                        ));
                    }
                    (true, "abs", []) => {
                        let shift = self.fresh_val();
                        ops.push(MlirOp::ConstInt {
                            result: shift.clone(),
                            value: 63,
                            ty: MlirType::I64,
                        });
                        let mask = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: mask.clone(),
                            op: ArithIntBinOp::ShRSI,
                            lhs: d.clone(),
                            rhs: shift,
                            ty: MlirType::I64,
                        });
                        let flipped = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: flipped.clone(),
                            op: ArithIntBinOp::XorI,
                            lhs: d,
                            rhs: mask.clone(),
                            ty: MlirType::I64,
                        });
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::SubI,
                            lhs: flipped,
                            rhs: mask,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    (true, "to_str", []) => {
                        return Some(self.emit_rt_call_op(
                            "avocet_duration_fmt",
                            vec![(d, MlirType::I64)],
                            Some(MlirType::AvocetStr),
                            false,
                            ops,
                        ));
                    }
                    (false, "elapsed", []) => {
                        let (now, _) = self.emit_rt_call_op(
                            "avocet_time_now_ns",
                            Vec::new(),
                            Some(MlirType::I64),
                            false,
                            ops,
                        );
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::SubI,
                            lhs: now,
                            rhs: d,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    (false, "since", [other]) => {
                        let (u, uty) = self.lower_operand(&other.operand, ops);
                        let u = self.coerce_type(u, &uty, &MlirType::I64, ops);
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::SubI,
                            lhs: d,
                            rhs: u,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    (false, "plus", [dur]) => {
                        let (u, uty) = self.lower_operand(&dur.operand, ops);
                        let u = self.coerce_type(u, &uty, &MlirType::I64, ops);
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::AddI,
                            lhs: d,
                            rhs: u,
                            ty: MlirType::I64,
                        });
                        return Some((res, MlirType::I64));
                    }
                    _ => {}
                }
            }
        }

        None
    }

    fn wasm_method<'b>(
        named_receivers: &HashMap<String, avocet_hir::LocalId>,
        callee: &'b str,
        args: &'b [avocet_mir::MirCfgArg],
    ) -> Option<(MirPlace, &'b str, &'b [avocet_mir::MirCfgArg])> {
        let (name, method) = callee.rsplit_once('.')?;
        if name.is_empty() {
            let (first, args) = args.split_first()?;
            let MirOperand::Place(receiver) = &first.operand else {
                return None;
            };
            return Some((receiver.clone(), method, args));
        }
        // A dynamic call such as `entry.points.push(value)` is represented in CFG
        // MIR by its dotted name. Recover the field place for copy-on-write and writeback.
        // `o[0].items.push(v)`: an element is indexed by a literal or a named local (Week 97).
        let local = |name: &str| {
            named_receivers.get(name).map(|&id| MirPlace::Local {
                id,
                name: name.to_string(),
            })
        };
        let indexed = |mut place: MirPlace, mut rest: &str| {
            while let Some(inner) = rest.strip_prefix('[') {
                let (index, tail) = inner.split_once(']')?;
                let index = if index.bytes().all(|b| b.is_ascii_digit()) && !index.is_empty() {
                    MirOperand::ConstInt(index.to_string())
                } else if let Some(local_place) = local(index) {
                    MirOperand::Place(local_place)
                } else {
                    let id = index.strip_prefix("_t")?.parse().ok()?;
                    MirOperand::Place(MirPlace::Temp(avocet_mir::TempId(id)))
                };
                place = MirPlace::Index {
                    site: (0, 0),
                    base: Box::new(place),
                    index: Box::new(index),
                };
                rest = tail;
            }
            rest.is_empty().then_some(place)
        };
        let split = |segment: &'b str| segment.split_at(segment.find('[').unwrap_or(segment.len()));
        let mut projections = name.split('.');
        let (root, rest) = split(projections.next()?);
        let place = if let Some(place) = local(root) {
            place
        } else {
            let id = root.strip_prefix("_t")?.parse().ok()?;
            MirPlace::Temp(avocet_mir::TempId(id))
        };
        let mut place = indexed(place, rest)?;
        for segment in projections {
            let (field, rest) = split(segment);
            place = indexed(
                MirPlace::Field {
                    base: Box::new(place),
                    field: field.to_string(),
                },
                rest,
            )?;
        }
        Some((place, method, args))
    }

    fn lower_wasm_mut_arg(
        &mut self,
        arg: &avocet_mir::MirCfgArg,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        match &arg.operand {
            MirOperand::Place(place @ (MirPlace::Local { .. } | MirPlace::Temp(_))) => {
                if let Some(key) = place_root_slot(place)
                    && let Some((slot, _)) = self.slotted.get(&key)
                {
                    return (slot.clone(), MlirType::AvocetPtr);
                }
            }
            MirOperand::Place(MirPlace::Field { base, field }) => {
                if let Some(ty) = self.place_avo_ty(base) {
                    let parent = self.lower_wasm_make_unique(base, &ty, ops);
                    let res = self.fresh_val();
                    let mut attrs = vec![("field".into(), MlirAttr::Str(field.clone()))];
                    if let Some(offset) = self.field_offset(&ty, field) {
                        attrs.push(("offset".into(), MlirAttr::Int(offset as i64)));
                    }
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.borrow_field".into(),
                        result: Some((res.clone(), MlirType::AvocetPtr)),
                        operands: vec![parent],
                        attrs,
                    });
                    return (res, MlirType::AvocetPtr);
                }
            }
            MirOperand::Place(MirPlace::Index { base, index, site }) => {
                if let Some(ty) = self.place_avo_ty(base) {
                    let (list, list_ty) = self.lower_wasm_make_unique(base, &ty, ops);
                    let (index, index_ty) = self.lower_operand(index, ops);
                    ops.push(MlirOp::AvocetBoundsCheck {
                        site: Some(*site),
                        base: list.clone(),
                        base_ty: list_ty.clone(),
                        base_name: place_symbolic_name(base),
                        index: index.clone(),
                        index_ty: index_ty.clone(),
                        index_name: Some(index.0.clone()),
                    });
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.borrow_index".into(),
                        result: Some((res.clone(), MlirType::AvocetPtr)),
                        operands: vec![(list, list_ty), (index, index_ty)],
                        attrs: vec![],
                    });
                    return (res, MlirType::AvocetPtr);
                }
            }
            _ => {}
        }
        let res = self.fresh_val();
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.unsupported_mutable_argument".into(),
            result: Some((res.clone(), MlirType::AvocetPtr)),
            operands: vec![],
            attrs: vec![],
        });
        (res, MlirType::AvocetPtr)
    }

    fn lower_wasm_make_unique(
        &mut self,
        receiver: &MirPlace,
        ty: &Ty,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        if let MirPlace::Field { base, .. } | MirPlace::Index { base, .. } = receiver
            && let Some(parent_ty) = self.place_avo_ty(base)
        {
            self.lower_wasm_make_unique(base, &parent_ty, ops);
        }
        let (value, val_ty) = self.lower_place_read(receiver, ops);
        let unique = self.fresh_val();
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.make_unique".into(),
            result: Some((unique.clone(), val_ty.clone())),
            operands: vec![(value, val_ty.clone())],
            attrs: self.make_unique_attrs(ty),
        });
        self.write_place_with(
            receiver,
            unique.clone(),
            val_ty.clone(),
            Displaced::Kept,
            ops,
        );
        (unique, val_ty)
    }

    fn lower_rvalue(
        &mut self,
        rvalue: &MirRvalue,
        expected_ty: Option<&MlirType>,
        expected_avo_ty: Option<&Ty>,
        span: ByteSpan,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        match rvalue {
            MirRvalue::Use(op) => self.lower_typed_operand(op, expected_ty, ops),
            MirRvalue::NumericConvert { target, operand } => {
                if self.wasm && target.narrow_int_range().is_some() {
                    let (value, ty) = self.lower_operand(operand, ops);
                    let signed = self.operand_signed(operand);
                    let wide = self.coerce_int(value, &ty, &MlirType::I64, signed, ops);
                    if matches!(ty, MlirType::F32 | MlirType::F64)
                        && let Some(MlirOp::AvocetGeneric { attrs, .. }) = ops.last_mut()
                    {
                        // Native conversions saturate to i64 first, then check the narrow range.
                        attrs.push(("saturating".into(), MlirAttr::Bool(true)));
                    }
                    if ty == MlirType::I64 && signed == Some(false) {
                        // A u64 with its high bit set cannot fit any narrow signed conversion.
                        self.int_range_assert(&wide, 0, CmpIPred::Sge, target, ops);
                    }
                    return self.check_wasm_narrow_result(wide, target, ops);
                }
                // `i64`, `u64`, `f32` and `f64` conversions match Cranelift and LLVM:
                // narrow integers widen with their signedness, `u64` integer conversions and
                // float-to-`u64` conversions range-check with `E3021`, and `u64`-to-float uses
                // unsigned conversion.
                if self.wasm {
                    let result_ty = if target.is_float() {
                        ty_to_mlir(target)
                    } else {
                        MlirType::I64
                    };
                    let (mut value, mut ty) = self.lower_operand(operand, ops);
                    let from_u64 =
                        ty == MlirType::I64 && self.operand_signed(operand) == Some(false);
                    if matches!(ty, MlirType::I8 | MlirType::I16 | MlirType::I32) {
                        let signed = self.operand_signed(operand);
                        value = self.coerce_int(value, &ty, &MlirType::I64, signed, ops);
                        ty = MlirType::I64;
                    }
                    let float_source = matches!(ty, MlirType::F32 | MlirType::F64);
                    if *target == Ty::U64 && float_source {
                        let zero = self.fresh_val();
                        ops.push(MlirOp::ConstFloat {
                            result: zero.clone(),
                            raw: "0.0".into(),
                            ty: ty.clone(),
                        });
                        let limit = self.fresh_val();
                        ops.push(MlirOp::ConstFloat {
                            result: limit.clone(),
                            raw: "18446744073709551616.0".into(),
                            ty: ty.clone(),
                        });
                        let ge_zero = self.fresh_val();
                        ops.push(MlirOp::CmpF {
                            result: ge_zero.clone(),
                            pred: CmpFPred::Oge,
                            lhs: value.clone(),
                            rhs: zero,
                            ty: ty.clone(),
                        });
                        let lt_limit = self.fresh_val();
                        ops.push(MlirOp::CmpF {
                            result: lt_limit.clone(),
                            pred: CmpFPred::Olt,
                            lhs: value.clone(),
                            rhs: limit,
                            ty: ty.clone(),
                        });
                        let fits = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: fits.clone(),
                            op: ArithIntBinOp::AndI,
                            lhs: ge_zero,
                            rhs: lt_limit,
                            ty: MlirType::I1,
                        });
                        ops.push(MlirOp::AvocetAssert {
                            cond: fits,
                            contract_kind: "integer_overflow".into(),
                            expr_text: "result fits u64".into(),
                        });
                    } else if *target == Ty::U64 && !from_u64 {
                        self.int_range_assert(&value, 0, CmpIPred::Sge, &Ty::U64, ops);
                    } else if *target == Ty::I64 && from_u64 {
                        self.int_range_assert(&value, 0, CmpIPred::Sge, &Ty::I64, ops);
                    }
                    let value = self.coerce_type(value, &ty, &result_ty, ops);
                    if float_source
                        && result_ty == MlirType::I64
                        && let Some(MlirOp::AvocetGeneric { attrs, .. }) = ops.last_mut()
                    {
                        attrs.push(("saturating".into(), MlirAttr::Bool(true)));
                        if *target == Ty::U64 {
                            attrs.push(("unsigned".into(), MlirAttr::Bool(true)));
                        }
                    } else if from_u64
                        && matches!(result_ty, MlirType::F32 | MlirType::F64)
                        && let Some(MlirOp::AvocetGeneric { attrs, .. }) = ops.last_mut()
                    {
                        attrs.push(("unsigned".into(), MlirAttr::Bool(true)));
                    }
                    return (value, result_ty);
                }
                let from_u64 = matches!(operand, MirOperand::ConstU64(_))
                    || matches!(operand, MirOperand::Place(place) if self.place_avo_ty(place) == Some(Ty::U64));
                let value = self.lower_operand(operand, ops);
                self.lower_native_numeric_convert(value, target, from_u64, ops)
            }
            MirRvalue::Unary { op, operand } => {
                let (v, ty) = self.lower_operand(operand, ops);
                match op {
                    UnaryOp::Neg => {
                        if self.wasm
                            && let Some(target) =
                                expected_avo_ty.filter(|ty| ty.narrow_int_range().is_some())
                        {
                            let zero = self.emit_default_value(&MlirType::I64, ops);
                            return self.lower_wasm_narrow_binop(
                                BinaryOp::Sub,
                                (zero, MlirType::I64),
                                (v, ty),
                                target,
                                ops,
                            );
                        }
                        let zero = self.emit_default_value(&ty, ops);
                        if (self.wasm || self.native_release) && ty == MlirType::I64 {
                            let signed = self.operand_signed(operand);
                            return self.lower_binop(
                                BinaryOp::Sub,
                                (zero, ty.clone()),
                                (v, ty),
                                [signed; 2],
                                ops,
                            );
                        }
                        let res = self.fresh_val();
                        if matches!(ty, MlirType::F32 | MlirType::F64) {
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.float_neg".into(),
                                result: Some((res.clone(), ty.clone())),
                                operands: vec![(v, ty.clone())],
                                attrs: Vec::new(),
                            });
                        } else {
                            let ity = ensure_int_ty(&ty);
                            let zv = self.coerce_type(zero, &ty, &ity, ops);
                            let vv = self.coerce_type(v, &ty, &ity, ops);
                            ops.push(MlirOp::ArithIntBin {
                                result: res.clone(),
                                op: ArithIntBinOp::SubI,
                                lhs: zv,
                                rhs: vv,
                                ty: ity.clone(),
                            });
                            return (res, ity);
                        }
                        (res, ty)
                    }
                    UnaryOp::Not => {
                        let b = self.coerce_type(v, &ty, &MlirType::I1, ops);
                        let one = self.fresh_val();
                        ops.push(MlirOp::ConstBool {
                            result: one.clone(),
                            value: true,
                        });
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::XorI,
                            lhs: b,
                            rhs: one,
                            ty: MlirType::I1,
                        });
                        (res, MlirType::I1)
                    }
                    UnaryOp::BitNot => {
                        let ity = ensure_int_ty(&ty);
                        let all_ones = self.fresh_val();
                        ops.push(MlirOp::ConstInt {
                            result: all_ones.clone(),
                            value: -1,
                            ty: ity.clone(),
                        });
                        let lhs = self.coerce_type(v, &ty, &ity, ops);
                        let res = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: res.clone(),
                            op: ArithIntBinOp::XorI,
                            lhs,
                            rhs: all_ones,
                            ty: ity.clone(),
                        });
                        if let Some(target) = expected_avo_ty
                            && matches!(target, Ty::U8 | Ty::U16 | Ty::U32)
                        {
                            let mask = (1_i64 << int_width(target)) - 1;
                            let mask_v = self.fresh_val();
                            ops.push(MlirOp::ConstInt {
                                result: mask_v.clone(),
                                value: mask,
                                ty: ity.clone(),
                            });
                            let masked = self.fresh_val();
                            ops.push(MlirOp::ArithIntBin {
                                result: masked.clone(),
                                op: ArithIntBinOp::AndI,
                                lhs: res,
                                rhs: mask_v,
                                ty: ity.clone(),
                            });
                            return (masked, ity);
                        }
                        (res, ity)
                    }
                    UnaryOp::Await => {
                        if self.native_release {
                            return (v, ty);
                        }
                        let out_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
                        let res = self.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.await".to_string(),
                            result: Some((res.clone(), out_ty.clone())),
                            operands: vec![(v, ty)],
                            attrs: Vec::new(),
                        });
                        (res, out_ty)
                    }
                }
            }
            MirRvalue::Binary { op, left, right }
            | MirRvalue::Shift {
                op, left, right, ..
            } => {
                if matches!(rvalue, MirRvalue::Binary { .. })
                    && matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                    && matches!(
                        (left, right),
                        (MirOperand::ConstNone, MirOperand::ConstNone)
                    )
                {
                    let res = self.fresh_val();
                    ops.push(MlirOp::ConstInt {
                        result: res.clone(),
                        value: i64::from(*op == BinaryOp::Eq),
                        ty: MlirType::I1,
                    });
                    return (res, MlirType::I1);
                }
                if matches!(rvalue, MirRvalue::Binary { .. })
                    && (self.wasm || self.native_release)
                    && matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                    && let Some((place, ty)) = match (left, right) {
                        (MirOperand::Place(place), MirOperand::ConstNone)
                        | (MirOperand::ConstNone, MirOperand::Place(place)) => {
                            self.place_avo_ty(place).map(|ty| (place, ty))
                        }
                        _ => None,
                    }
                    && matches!(ty, Ty::Optional(_))
                {
                    // `x == none` and `none == x` read only the tag: a null box or a zero `Id`
                    // handle. Only the non-`none` operand is lowered.
                    let value = self.lower_operand(&MirOperand::Place(place.clone()), ops);
                    let res = self.fresh_val();
                    let negate = ("negate".to_string(), MlirAttr::Bool(*op == BinaryOp::Ne));
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.none_eq".into(),
                        result: Some((res.clone(), MlirType::I1)),
                        operands: vec![value],
                        attrs: vec![
                            (
                                "two_word".into(),
                                MlirAttr::Bool(is_two_word_id_optional(&ty)),
                            ),
                            negate,
                        ],
                    });
                    return (res, MlirType::I1);
                }
                let (lv, lty) = self.lower_operand(left, ops);
                let (rv, rty) = self.lower_operand(right, ops);
                if let MirRvalue::Shift {
                    left_ty, right_ty, ..
                } = rvalue
                {
                    let result_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                    return self.lower_checked_shift(
                        *op == BinaryOp::Shl,
                        (lv, lty),
                        (rv, rty),
                        (left_ty, right_ty),
                        result_ty,
                        ops,
                    );
                }
                if self.wasm
                    && matches!(
                        op,
                        BinaryOp::Add
                            | BinaryOp::Sub
                            | BinaryOp::Mul
                            | BinaryOp::Div
                            | BinaryOp::Mod
                    )
                    && let Some(target) =
                        expected_avo_ty.filter(|ty| ty.narrow_int_range().is_some())
                {
                    return self.lower_wasm_narrow_binop(*op, (lv, lty), (rv, rty), target, ops);
                }
                let negate = ("negate".to_string(), MlirAttr::Bool(*op == BinaryOp::Ne));
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                    && let Some(Ty::Map { value, .. }) =
                        [left, right].into_iter().find_map(|operand| match operand {
                            MirOperand::Place(place) => self.place_avo_ty(place),
                            _ => None,
                        })
                {
                    // DESIGN-FE-003: only the Map primitive of a Map's generated equality
                    // function stays a `Binary`. Values compare by a primitive comparison or by
                    // the value type's generated function; no plan crosses into the backend.
                    let value_attr = match map_value_kind(&value) {
                        Some(kind) => ("value_kind".to_string(), MlirAttr::Str(kind.into())),
                        None => (
                            "value_fn".to_string(),
                            MlirAttr::Str(avocet_mir::value_eq_glue::eq_function_name(&value)),
                        ),
                    };
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_eq".into(),
                        result: Some((res.clone(), MlirType::I1)),
                        operands: vec![(lv, lty), (rv, rty)],
                        attrs: vec![value_attr, negate],
                    });
                    return (res, MlirType::I1);
                }
                let signs = [self.operand_signed(left), self.operand_signed(right)];
                self.lower_binop(*op, (lv, lty), (rv, rty), signs, ops)
            }
            MirRvalue::StrAppendOwned { left, right } => {
                let left = self.lower_operand(left, ops);
                let right = self.lower_operand(right, ops);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: if self.wasm {
                        "avocet.str_concat"
                    } else {
                        "avocet.str_append_owned"
                    }
                    .into(),
                    result: Some((res.clone(), MlirType::AvocetStr)),
                    operands: vec![left, right],
                    attrs: if self.wasm {
                        vec![("owned_left".into(), MlirAttr::Bool(true))]
                    } else {
                        vec![]
                    },
                });
                (res, MlirType::AvocetStr)
            }
            MirRvalue::DropReuse { place, type_name } => {
                let layout = self
                    .place_avo_ty(place)
                    .and_then(|ty| self.value_layouts.record_layout(&ty).ok());
                let (val, val_ty) = self.lower_place_read(place, ops);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetDropReuse {
                    result: res.clone(),
                    value: val,
                    value_ty: val_ty,
                    avocet_ty: type_name.clone(),
                    payload_size: layout.as_ref().map_or(0, |layout| layout.size),
                    payload_align: layout.as_ref().map_or(0, |layout| layout.align),
                });
                (res, MlirType::AvocetReuseToken)
            }
            MirRvalue::AllocAt {
                token,
                type_name,
                fields,
                preserved_fields,
                ..
            } => {
                let tok_val = token.as_ref().map(|t| {
                    let (tv, tty) = self.lower_operand(t, ops);
                    self.coerce_type(tv, &tty, &MlirType::AvocetReuseToken, ops)
                });
                let record_ty = expected_avo_ty.cloned().unwrap_or_else(|| Ty::Named {
                    name: type_name.clone(),
                    args: Vec::new(),
                });
                let mut lowered_fields = Vec::with_capacity(fields.len());
                for (fname, fop) in fields {
                    let (fv, fty) = self.lower_operand(fop, ops);
                    let (fv, fty) = self.coerce_to_field(&record_ty, fname, fv, fty, ops);
                    lowered_fields.push((fname.clone(), fv, fty));
                }
                // A reused cell keeps its preserved fields, so `fields` may skip some: key each
                // `field_offset_<i>` by the position in `fields`, not by the record field index.
                let mut layout_attrs: Vec<(String, MlirAttr)> = self
                    .record_layout_attrs(&record_ty)
                    .into_iter()
                    .filter(|(key, _)| !key.starts_with("field_offset_"))
                    .collect();
                for (index, (fname, _, _)) in lowered_fields.iter().enumerate() {
                    if let Some(offset) = self.field_offset(&record_ty, fname) {
                        layout_attrs.push((
                            format!("field_offset_{index}"),
                            MlirAttr::Int(offset as i64),
                        ));
                    }
                }
                let names: Vec<String> = lowered_fields
                    .iter()
                    .map(|(name, _, _)| name.clone())
                    .collect();
                layout_attrs.extend(self.zero_sized_field_attrs(&record_ty, &names));
                let res = self.fresh_val();
                let res_ty = MlirType::AvocetObj;
                ops.push(MlirOp::AvocetAllocAt {
                    result: res.clone(),
                    token: tok_val,
                    type_name: type_name.clone(),
                    fields: lowered_fields,
                    preserved_fields: preserved_fields.clone(),
                    layout_attrs,
                    result_ty: res_ty.clone(),
                });
                (res, res_ty)
            }
            // A struct variant owns its field values, stored after the tag in declaration order
            // like a tuple variant's payload, as Cranelift's native path builds it (Week 97).
            MirRvalue::StructInit {
                type_name, fields, ..
            } if self.native_release
                && let Some((tag, payload_tys)) =
                    self.native_enum_variant(type_name, fields.len(), expected_avo_ty)
                && let Some(order) = self.struct_variant_fields(type_name) =>
            {
                let mut operands = Vec::with_capacity(order.len());
                for (name, ty) in order.iter().zip(&payload_tys) {
                    let Some((_, op)) = fields.iter().find(|(field, _)| field == name) else {
                        continue;
                    };
                    let (value, value_ty) = self.lower_operand(op, ops);
                    operands.push(self.coerce_none(&ty_to_mlir(ty), value, value_ty, ops));
                }
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.enum_new".into(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands,
                    attrs: self.enum_box_attrs(type_name, tag, &payload_tys),
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::StructInit {
                type_name, fields, ..
            } => {
                let record_ty = expected_avo_ty.cloned().unwrap_or_else(|| Ty::Named {
                    name: type_name.clone(),
                    args: Vec::new(),
                });
                let mut operands = Vec::with_capacity(fields.len());
                let mut names = Vec::with_capacity(fields.len());
                for (fname, fop) in fields {
                    names.push(fname.clone());
                    let (fv, fty) = self.lower_operand(fop, ops);
                    operands.push(self.coerce_to_field(&record_ty, fname, fv, fty, ops));
                }
                // The payloads of a struct variant are stored in declaration order.
                let mut variant_attrs = Vec::new();
                if self.wasm
                    && let Some((_, tys, _)) =
                        self.enum_variant_payloads(type_name, fields.len(), expected_avo_ty)
                    && let Some(order) = self.struct_variant_fields(type_name)
                {
                    let mut ordered = Vec::with_capacity(order.len());
                    for (name, ty) in order.iter().zip(&tys) {
                        if let Some(at) = names.iter().position(|field| field == name) {
                            let (value, value_ty) = operands[at].clone();
                            ordered.push(self.coerce_none(&ty_to_mlir(ty), value, value_ty, ops));
                        }
                    }
                    operands = ordered;
                    names = order;
                    if let Ok(layout) = self.value_layouts.enum_box_layout(&tys) {
                        variant_attrs = layout_attrs(&layout);
                    }
                }
                let res = self.fresh_val();
                let mut attrs = vec![
                    ("ty".to_string(), MlirAttr::Str(type_name.clone())),
                    ("fields".to_string(), MlirAttr::StrArray(names.clone())),
                ];
                if variant_attrs.is_empty() {
                    attrs.extend(self.operand_layout_attrs(&record_ty, &names));
                    attrs.extend(self.zero_sized_field_attrs(&record_ty, &names));
                } else {
                    attrs.extend(variant_attrs);
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.alloc_struct".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands,
                    attrs,
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::StackStructInit {
                type_name, fields, ..
            } => {
                let record_ty = expected_avo_ty.cloned().unwrap_or_else(|| Ty::Named {
                    name: type_name.clone(),
                    args: Vec::new(),
                });
                let mut operands = Vec::with_capacity(fields.len());
                let mut names = Vec::with_capacity(fields.len());
                for (fname, fop) in fields {
                    names.push(fname.clone());
                    let (fv, fty) = self.lower_operand(fop, ops);
                    operands.push(self.coerce_to_field(&record_ty, fname, fv, fty, ops));
                }
                let res = self.fresh_val();
                let mut attrs = vec![
                    ("ty".to_string(), MlirAttr::Str(type_name.clone())),
                    ("fields".to_string(), MlirAttr::StrArray(names.clone())),
                    ("stack_promoted".to_string(), MlirAttr::Bool(true)),
                ];
                attrs.extend(self.operand_layout_attrs(&record_ty, &names));
                attrs.extend(self.zero_sized_field_attrs(&record_ty, &names));
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.stack_struct".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands,
                    attrs,
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::ListInit(elems) => {
                let elem_ty = match expected_avo_ty {
                    Some(Ty::List(elem)) => Some(ty_to_mlir(elem)),
                    _ => None,
                };
                let operands: Vec<_> = elems
                    .iter()
                    .map(|elem| {
                        let (value, actual_ty) = self.lower_operand(elem, ops);
                        if let Some(expected) = &elem_ty {
                            let value = self.coerce_type(value, &actual_ty, expected, ops);
                            (value, expected.clone())
                        } else {
                            (value, actual_ty)
                        }
                    })
                    .collect();
                let res_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetList);
                let res = self.fresh_val();
                let attrs = expected_avo_ty
                    .and_then(|ty| match ty {
                        Ty::List(elem) => self.value_layouts.memory_layout(elem).ok(),
                        _ => None,
                    })
                    .map(|layout| {
                        vec![
                            ("stride".into(), MlirAttr::Int(layout.stride as i64)),
                            ("elem_size".into(), MlirAttr::Int(layout.size as i64)),
                            ("elem_align".into(), MlirAttr::Int(layout.align as i64)),
                        ]
                    })
                    .unwrap_or_default();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.alloc_list".to_string(),
                    result: Some((res.clone(), res_ty.clone())),
                    operands,
                    attrs,
                });
                (res, res_ty)
            }
            MirRvalue::StackListInit(elems) => {
                let elem_ty = match expected_avo_ty {
                    Some(Ty::List(elem)) => Some(ty_to_mlir(elem)),
                    _ => None,
                };
                let operands: Vec<_> = elems
                    .iter()
                    .map(|elem| {
                        let (value, actual_ty) = self.lower_operand(elem, ops);
                        if let Some(expected) = &elem_ty {
                            let value = self.coerce_type(value, &actual_ty, expected, ops);
                            (value, expected.clone())
                        } else {
                            (value, actual_ty)
                        }
                    })
                    .collect();
                let res_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetList);
                let res = self.fresh_val();
                let attrs = expected_avo_ty
                    .and_then(|ty| match ty {
                        Ty::List(elem) => self.value_layouts.memory_layout(elem).ok(),
                        _ => None,
                    })
                    .map(|layout| {
                        vec![
                            ("stride".into(), MlirAttr::Int(layout.stride as i64)),
                            ("elem_size".into(), MlirAttr::Int(layout.size as i64)),
                            ("elem_align".into(), MlirAttr::Int(layout.align as i64)),
                        ]
                    })
                    .unwrap_or_default();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.stack_list".to_string(),
                    result: Some((res.clone(), res_ty.clone())),
                    operands,
                    attrs: [
                        attrs,
                        vec![("stack_promoted".to_string(), MlirAttr::Bool(true))],
                    ]
                    .concat(),
                });
                (res, res_ty)
            }
            // The literal `()` has the type `()`, not that of a tuple: it is a word, no record.
            MirRvalue::TupleInit(_) if expected_avo_ty == Some(&Ty::Unit) => {
                self.lower_operand(&MirOperand::ConstUnit, ops)
            }
            MirRvalue::TupleInit(elems) => {
                let record_ty = expected_avo_ty
                    .cloned()
                    .unwrap_or_else(|| Ty::Tuple(Vec::new()));
                let operands: Vec<_> = elems
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let (ev, ety) = self.lower_operand(e, ops);
                        self.coerce_to_field(&record_ty, &i.to_string(), ev, ety, ops)
                    })
                    .collect();
                let names: Vec<String> = (0..elems.len()).map(|i| i.to_string()).collect();
                let mut attrs = self.record_layout_attrs(&record_ty);
                attrs.extend(self.zero_sized_field_attrs(&record_ty, &names));
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.tuple".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands,
                    attrs,
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::MapInit(entries) => {
                // The runtime key representation and concrete descriptor for the moved values.
                let kinds = match expected_avo_ty {
                    Some(Ty::Map { key, value }) => map_key_kind(key)
                        .filter(|_| matches!(key.as_ref(), Ty::I64 | Ty::Bool | Ty::Str))
                        .zip(map_descriptor_attrs(
                            self.value_layouts,
                            self.enum_defs,
                            value,
                        ))
                        .map(|(key_kind, descriptor)| (key_kind, descriptor, ty_to_mlir(value))),
                    _ => None,
                };
                let mut operands = Vec::with_capacity(entries.len() * 2);
                for (k, v) in entries {
                    operands.push(self.lower_operand(k, ops));
                    let (value, ty) = self.lower_operand(v, ops);
                    operands.push(match &kinds {
                        Some((_, _, value_ty)) => (
                            self.coerce_type(value, &ty, value_ty, ops),
                            value_ty.clone(),
                        ),
                        None => (value, ty),
                    });
                }
                let res = self.fresh_val();
                let mut attrs = kinds
                    .map(|(key, (size, align, release), value_mlir_ty)| {
                        vec![
                            ("key_kind".to_string(), MlirAttr::Int(key as i64)),
                            ("value_size".to_string(), MlirAttr::Int(size as i64)),
                            ("value_align".to_string(), MlirAttr::Int(align as i64)),
                            ("value_release".to_string(), MlirAttr::Str(release)),
                            ("value_ty".to_string(), MlirAttr::Type(value_mlir_ty)),
                        ]
                    })
                    .unwrap_or_default();
                if self.wasm
                    && let Some(ty @ Ty::Map { key, .. }) = expected_avo_ty
                {
                    attrs.push(("ty".into(), MlirAttr::Str(ty.to_string())));
                    attrs.push(("key_str".into(), MlirAttr::Bool(**key == Ty::Str)));
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.map".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands,
                    attrs,
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::StringInterp {
                parts,
                has_format_spec,
            } => {
                let mut formatted = Vec::new();
                let operands: Vec<_> = parts
                    .iter()
                    .map(|part| {
                        let value = self.lower_operand(part, ops);
                        // A narrow integer field formats as its `i64` value (Week 96).
                        let value = match value {
                            (v, ty @ (MlirType::I8 | MlirType::I16 | MlirType::I32))
                                if self.native_release || self.wasm =>
                            {
                                let signed = self.operand_signed(part);
                                let v = self.coerce_int(v, &ty, &MlirType::I64, signed, ops);
                                (v, MlirType::I64)
                            }
                            other => other,
                        };
                        if self.wasm
                            && let MirOperand::Place(place) = part
                            && self
                                .place_avo_ty(place)
                                .is_some_and(|ty| ty.named_type_name() == Some("std.time.Duration"))
                        {
                            let res = self.fresh_val();
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.call_builtin".into(),
                                result: Some((res.clone(), MlirType::AvocetStr)),
                                operands: vec![value],
                                attrs: vec![(
                                    "callee".into(),
                                    MlirAttr::Str("std.time.Duration.to_str".into()),
                                )],
                            });
                            formatted.push(res.clone());
                            (res, MlirType::AvocetStr)
                        } else {
                            value
                        }
                    })
                    .collect();
                // The Avocet type of each part, which the MLIR type alone does not tell apart
                // (`u64` and `Duration` are `i64` words too): native LLVM formats only the parts
                // Cranelift's native path formats (Week 93).
                let part_tys = parts
                    .iter()
                    .map(|part| match part {
                        MirOperand::Place(place) => self
                            .place_avo_ty(place)
                            .map_or_else(|| "?".to_string(), |ty| ty.to_string()),
                        MirOperand::ConstInt(_)
                        | MirOperand::ConstU64(_)
                        | MirOperand::ConstFloat(_)
                        | MirOperand::ConstFloat32(_)
                        | MirOperand::ConstBool(_)
                        | MirOperand::ConstStr(_) => "const".to_string(),
                        _ => "?".to_string(),
                    })
                    .collect();
                let mut attrs = vec![("part_tys".to_string(), MlirAttr::StrArray(part_tys))];
                if *has_format_spec {
                    attrs.push(("has_format_spec".into(), MlirAttr::Bool(true)));
                }
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.str_interp".to_string(),
                    result: Some((res.clone(), MlirType::AvocetStr)),
                    operands,
                    attrs,
                });
                for text in formatted {
                    self.emit_value_drop(text, MlirType::AvocetStr, &Ty::Str, ops);
                }
                (res, MlirType::AvocetStr)
            }
            MirRvalue::Lambda { params } => {
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.closure".to_string(),
                    result: Some((res.clone(), MlirType::AvocetObj)),
                    operands: Vec::new(),
                    attrs: vec![("params".to_string(), MlirAttr::StrArray(params.clone()))],
                });
                (res, MlirType::AvocetObj)
            }
            MirRvalue::OldSnapshot(expr_str) => {
                let res_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.old".to_string(),
                    result: Some((res.clone(), res_ty.clone())),
                    operands: Vec::new(),
                    attrs: vec![("expr".to_string(), MlirAttr::Str(expr_str.clone()))],
                });
                (res, res_ty)
            }
            MirRvalue::VariantTag(op) => {
                let (v, ty) = self.lower_operand(op, ops);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.variant_tag".to_string(),
                    result: Some((res.clone(), MlirType::I64)),
                    operands: vec![(v, ty)],
                    attrs: Vec::new(),
                });
                (res, MlirType::I64)
            }
            MirRvalue::VariantField {
                operand,
                variant,
                index,
            } => {
                let (v, ty) = self.lower_operand(operand, ops);
                // `ffi.Ptr?` and `Id<T>?` use the zero niche: the value is its own payload.
                if (self.native_release || self.wasm && ty == MlirType::I128)
                    && let MirOperand::Place(place) = operand
                    && let Some(box_ty) = self.place_avo_ty(place)
                    && avocet_hir::is_niche_optional(&box_ty)
                {
                    return (v, ty);
                }
                let out_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
                let res = self.fresh_val();
                let mut attrs = vec![("index".to_string(), MlirAttr::Int(*index as i64))];
                if let Some(offset) = self.payload_offset(operand, *variant, *index) {
                    attrs.push(("offset".to_string(), MlirAttr::Int(offset as i64)));
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.variant_field".to_string(),
                    result: Some((res.clone(), out_ty.clone())),
                    operands: vec![(v, ty)],
                    attrs,
                });
                (res, out_ty)
            }
            MirRvalue::UnwrapTry(op) => {
                let (v, ty) = self.lower_operand(op, ops);
                // `ffi.Ptr?` and `Id<T>?` use the zero niche: the value is its own payload
                // (Week 97).
                if self.native_release
                    && let MirOperand::Place(place) = op
                    && let Some(Ty::Optional(inner)) = self.place_avo_ty(place)
                    && matches!(
                        inner.named_type_name(),
                        Some(avocet_ffi::FFI_PTR | "std.arena.Id")
                    )
                {
                    return (v, ty);
                }
                let out_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
                let res = self.fresh_val();
                // Cranelift's native path hands the box to the unwrap: a heap payload is kept
                // and the box released, so a native Release build needs its layout.
                let mut attrs = Vec::new();
                if self.wasm
                    && let MirOperand::Place(place) = op
                    && let Some(box_ty) = self.place_avo_ty(place)
                    && let Ty::Optional(inner) | Ty::Result { ok: inner, .. } = box_ty
                {
                    attrs.push((
                        "payload_rc".to_string(),
                        MlirAttr::Bool(avocet_mir::needs_rc(&inner)),
                    ));
                }
                if self.native_release
                    && let MirOperand::Place(place) = op
                    && let Some(box_ty) = self.place_avo_ty(place)
                    && let Some(layout) =
                        release_layout(self.value_layouts, self.enum_defs, &box_ty)
                    && matches!(layout.chars().next(), Some('O' | 'X'))
                {
                    let payload_rc = match &box_ty {
                        Ty::Optional(inner) | Ty::Result { ok: inner, .. } => {
                            avocet_mir::needs_rc(inner)
                        }
                        _ => false,
                    };
                    attrs.push(("box_layout".to_string(), MlirAttr::Str(layout)));
                    attrs.push(("payload_rc".to_string(), MlirAttr::Bool(payload_rc)));
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.unwrap_try".to_string(),
                    result: Some((res.clone(), out_ty.clone())),
                    operands: vec![(v, ty)],
                    attrs,
                });
                (res, out_ty)
            }
            MirRvalue::PropagateTry(op) => {
                let (v, ty) = self.lower_operand(op, ops);
                let out_ty = self.return_ty.clone().unwrap_or(MlirType::AvocetObj);
                let res = self.fresh_val();
                // Cranelift's native path returns `none` for an optional and the `Err` box
                // itself for a `Result`, re-boxing when source and return `Result` box sizes
                // differ (16B <-> 24B).
                let mut attrs = Vec::new();
                if (self.native_release || self.wasm)
                    && let MirOperand::Place(place) = op
                    && let Some(source) = self.place_avo_ty(place)
                {
                    let optional = matches!(source, Ty::Optional(_));
                    attrs.push(("optional".to_string(), MlirAttr::Bool(optional)));
                    if self.wasm
                        && let Ty::Result { err, .. } = &source
                        && let (Ok(src_size), Ok(dst_size)) = (
                            self.value_layouts.tagged_box_size(&source),
                            self.value_layouts.tagged_box_size(&self.return_avo_ty),
                        )
                    {
                        attrs.push(("source_box_size".into(), MlirAttr::Int(src_size as i64)));
                        attrs.push(("target_box_size".into(), MlirAttr::Int(dst_size as i64)));
                        attrs.push(("err_ty".into(), MlirAttr::Type(ty_to_mlir(err))));
                        attrs.push(("err_rc".into(), MlirAttr::Bool(avocet_mir::needs_rc(err))));
                    }
                    if self.native_release
                        && !optional
                        && let Ty::Result { err, .. } = &source
                        && let (Ok(src_size), Ok(dst_size)) = (
                            self.value_layouts.tagged_box_size(&source),
                            self.value_layouts.tagged_box_size(&self.return_avo_ty),
                        )
                        && src_size != dst_size
                        && let Some(source_layout) =
                            release_layout(self.value_layouts, self.enum_defs, &source)
                    {
                        attrs.push((
                            "target_box_size".to_string(),
                            MlirAttr::Int(dst_size as i64),
                        ));
                        attrs.push(("source_layout".to_string(), MlirAttr::Str(source_layout)));
                        attrs.push(("err_ty".to_string(), MlirAttr::Type(ty_to_mlir(err))));
                        attrs.push((
                            "err_rc".to_string(),
                            MlirAttr::Bool(avocet_mir::needs_rc(err)),
                        ));
                    }
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.propagate_try".to_string(),
                    result: Some((res.clone(), out_ty.clone())),
                    operands: vec![(v, ty)],
                    attrs,
                });
                (res, out_ty)
            }
            MirRvalue::IterNext(op) => {
                let (v, ty) = self.lower_operand(op, ops);
                let out_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.iter_next".to_string(),
                    result: Some((res.clone(), out_ty.clone())),
                    operands: vec![(v, ty)],
                    attrs: Vec::new(),
                });
                (res, out_ty)
            }
            MirRvalue::AsyncSpawn(desc) => {
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.async_block".to_string(),
                    result: Some((res.clone(), MlirType::AvocetTaskHandle)),
                    operands: Vec::new(),
                    attrs: vec![("desc".to_string(), MlirAttr::Str(desc.clone()))],
                });
                (res, MlirType::AvocetTaskHandle)
            }
            MirRvalue::FloatUnary { op, operand } => {
                let (value, ty) = self.lower_operand(operand, ops);
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: format!("avocet.float_{}", op.name()),
                    result: Some((res.clone(), ty.clone())),
                    operands: vec![(value, ty.clone())],
                    attrs: Vec::new(),
                });
                (res, ty)
            }
            MirRvalue::FloatMinMax {
                is_max,
                left,
                right,
            } => {
                let lhs = self.lower_operand(left, ops);
                let rhs = self.lower_operand(right, ops);
                let ty = expected_ty.cloned().unwrap_or_else(|| lhs.1.clone());
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.float_minmax".into(),
                    result: Some((res.clone(), ty.clone())),
                    operands: vec![lhs, rhs],
                    attrs: vec![("is_max".into(), MlirAttr::Bool(*is_max))],
                });
                (res, ty)
            }
            MirRvalue::Call { callee, args } => {
                match (callee.as_str(), args.as_slice()) {
                    ("$map_for_next", [keys, index, len]) => {
                        let result = self.fresh_val();
                        if let Some(cursor) = self.map_cursor_arg(keys) {
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.map_iter_next".into(),
                                result: Some((result.clone(), MlirType::I1)),
                                operands: vec![(cursor, MlirType::AvocetPtr)],
                                attrs: Vec::new(),
                            });
                        } else {
                            let (lhs, ty) = self.lower_operand(&index.operand, ops);
                            let (rhs, _) = self.lower_operand(&len.operand, ops);
                            ops.push(MlirOp::CmpI {
                                result: result.clone(),
                                pred: CmpIPred::Slt,
                                lhs,
                                rhs,
                                ty,
                            });
                        }
                        return (result, MlirType::I1);
                    }
                    ("$map_for_advance", [keys, index]) => {
                        if self.map_cursor_arg(keys).is_some() {
                            return self.lower_operand(&MirOperand::ConstInt("0".into()), ops);
                        }
                        let (lhs, ty) = self.lower_operand(&index.operand, ops);
                        let (rhs, _) = self.lower_operand(&MirOperand::ConstInt("1".into()), ops);
                        let result = self.fresh_val();
                        ops.push(MlirOp::ArithIntBin {
                            result: result.clone(),
                            op: ArithIntBinOp::AddI,
                            lhs,
                            rhs,
                            ty: ty.clone(),
                        });
                        return (result, ty);
                    }
                    ("$map_for_end", [_, keys]) => {
                        if let Some(cursor) = self.map_cursor_arg(keys) {
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.map_iter_end".into(),
                                result: None,
                                operands: vec![(cursor, MlirType::AvocetPtr)],
                                attrs: Vec::new(),
                            });
                        }
                        return self.lower_operand(&MirOperand::ConstUnit, ops);
                    }
                    _ => {}
                }

                if self.native_release
                    && matches!(
                        callee.as_str(),
                        "std.par.map" | "std.par.zip_map" | "std.par.reduce"
                    )
                    && self.par_lambdas.contains_key(&span)
                {
                    return self.lower_native_par(callee, args, span, ops);
                }
                // A component has no tasks, so the check after `await` never cancels.
                if self.wasm && callee == "task.is_cancelled" && args.is_empty() {
                    return self.lower_operand(&MirOperand::ConstBool(false), ops);
                }
                if (self.native_release || self.wasm)
                    && let Some(type_name) = callee.strip_prefix("$numeric_clamp:")
                    && let Some(ty) = Ty::from_primitive_name(type_name)
                    && let [x, lo, hi] = args.as_slice()
                {
                    let mut operands = vec![
                        self.lower_operand(&x.operand, ops),
                        self.lower_operand(&lo.operand, ops),
                        self.lower_operand(&hi.operand, ops),
                    ];
                    let result_ty = expected_ty.cloned().unwrap_or_else(|| ty_to_mlir(&ty));
                    // WASM compares integers as 64-bit words widened with their signedness.
                    let mut clamp_ty = result_ty.clone();
                    if self.wasm
                        && matches!(result_ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
                    {
                        for (value, value_ty) in &mut operands {
                            *value = self.coerce_int(
                                value.clone(),
                                value_ty,
                                &MlirType::I64,
                                int_signed(&ty),
                                ops,
                            );
                            *value_ty = MlirType::I64;
                        }
                        clamp_ty = MlirType::I64;
                    }
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.checked_clamp".into(),
                        result: Some((res.clone(), clamp_ty.clone())),
                        operands,
                        attrs: vec![
                            ("value_type".into(), MlirAttr::Str(ty.to_string())),
                            (
                                "bounds_proven_valid".into(),
                                MlirAttr::Bool(clamp_bounds_are_proven_valid(
                                    &ty,
                                    &lo.operand,
                                    &hi.operand,
                                )),
                            ),
                        ],
                    });
                    if clamp_ty != result_ty {
                        let narrow = self.coerce_type(res, &clamp_ty, &result_ty, ops);
                        return (narrow, result_ty);
                    }
                    return (res, result_ty);
                }
                if self.native_release
                    && !self.fn_ret_tys.contains_key(callee)
                    && let Some((receiver, "__slice", [start, end])) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                {
                    let receiver_ty = self.place_avo_ty(&receiver);
                    if matches!(receiver_ty, Some(Ty::List(_))) {
                        let list = self.lower_place_read(&receiver, ops);
                        let operands = vec![
                            list,
                            self.lower_operand(&start.operand, ops),
                            self.lower_operand(&end.operand, ops),
                        ];
                        // A list of boxes or of scalars stored at their natural size (`[i64]`,
                        // `[f64]`, `[bool]`): the runtime copies each element by the list's stride.
                        if let Some(list_ty) = match operands.as_slice() {
                            [
                                (_, list_ty @ (MlirType::AvocetList | MlirType::TensorDyn(_))),
                                (_, MlirType::I64),
                                (_, MlirType::I64),
                            ] => Some(list_ty.clone()),
                            _ => None,
                        } {
                            let result = self.fresh_val();
                            let dup_elements = matches!(
                                receiver_ty,
                                Some(Ty::List(ref elem)) if avocet_mir::needs_rc(elem)
                            );
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.list_slice".into(),
                                result: Some((result.clone(), list_ty.clone())),
                                operands,
                                attrs: vec![("dup_elements".into(), MlirAttr::Bool(dup_elements))],
                            });
                            return (result, list_ty);
                        }
                    }
                }
                if (self.native_release || self.wasm)
                    && callee == ".get"
                    && let [map, key] = args.as_slice()
                    && let MirOperand::Place(place) = &map.operand
                    && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
                    && let Ty::Map { value, .. } = &ty
                    && let Some(mut attrs) = self.map_value_attrs(value)
                {
                    let result = self.fresh_val();
                    let result_ty = Ty::Optional(value.clone());
                    let result_mlir_ty = ty_to_mlir(&result_ty);
                    let operands = vec![
                        self.lower_operand(&map.operand, ops),
                        self.lower_operand(&key.operand, ops),
                    ];
                    attrs.push((
                        "value_signed".into(),
                        MlirAttr::Bool(matches!(value.as_ref(), Ty::I8 | Ty::I16 | Ty::I32)),
                    ));
                    attrs.push((
                        "niche_optional".into(),
                        MlirAttr::Bool(avocet_hir::is_niche_optional(&result_ty)),
                    ));
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_try_get".into(),
                        result: Some((result.clone(), result_mlir_ty.clone())),
                        operands,
                        attrs,
                    });
                    return (result, result_mlir_ty);
                }
                if (self.native_release || self.wasm)
                    && callee == "value.__map_get"
                    && let [map, key] = args.as_slice()
                    && let MirOperand::Place(place) = &map.operand
                    && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
                    && let Ty::Map { value, .. } = &ty
                    && let Some(attrs) = self.map_value_attrs(value)
                {
                    let result = self.fresh_val();
                    let ty = ty_to_mlir(value);
                    if let Some(cursor) = self.map_cursor_index(&key.operand) {
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.map_iter_value".into(),
                            result: Some((result.clone(), ty.clone())),
                            operands: vec![(cursor, MlirType::AvocetPtr)],
                            attrs,
                        });
                        // The MIR Map read returns an owned value. Retain its heap object
                        // directly without cloning the slot or performing a keyed lookup.
                        if avocet_mir::needs_rc(value) {
                            ops.push(MlirOp::AvocetDup {
                                value: result.clone(),
                                ty: ty.clone(),
                                avocet_ty: value.to_string(),
                            });
                        }
                        return self.read_map_value(result, ty, value, ops);
                    }
                    let operands = vec![
                        self.lower_operand(&map.operand, ops),
                        self.lower_operand(&key.operand, ops),
                    ];
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_get".into(),
                        result: Some((result.clone(), ty.clone())),
                        operands,
                        attrs,
                    });
                    return self.read_map_value(result, ty, value, ops);
                }
                if (self.native_release || self.wasm)
                    && callee == ".remove"
                    && let [map, key] = args.as_slice()
                    && let MirOperand::Place(place) = &map.operand
                    && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
                    && let Ty::Map { value, .. } = &ty
                    && let Some(mut attrs) = self.map_value_attrs(value)
                {
                    let result = self.fresh_val();
                    let opt_ty = Ty::Optional(value.clone());
                    let result_ty = expected_ty.cloned().unwrap_or_else(|| ty_to_mlir(&opt_ty));
                    let (unique_map, unique_map_ty) = self.lower_wasm_make_unique(place, &ty, ops);
                    let operands = vec![
                        (unique_map, unique_map_ty),
                        self.lower_operand(&key.operand, ops),
                    ];
                    attrs.push((
                        "value_signed".into(),
                        MlirAttr::Bool(matches!(value.as_ref(), Ty::I8 | Ty::I16 | Ty::I32)),
                    ));
                    attrs.push((
                        "niche_optional".into(),
                        MlirAttr::Bool(avocet_hir::is_niche_optional(&opt_ty)),
                    ));
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_remove".into(),
                        result: Some((result.clone(), result_ty.clone())),
                        operands,
                        attrs,
                    });
                    return (result, result_ty);
                }
                if (self.native_release || self.wasm)
                    && callee == ".contains"
                    && let [map, key] = args.as_slice()
                    && let MirOperand::Place(place) = &map.operand
                    && matches!(self.place_avo_ty(place), Some(Ty::Map { .. }))
                {
                    let result = self.fresh_val();
                    let result_ty = MlirType::I1;
                    let operands = vec![
                        self.lower_operand(&map.operand, ops),
                        self.lower_operand(&key.operand, ops),
                    ];
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_contains".into(),
                        result: Some((result.clone(), result_ty.clone())),
                        operands,
                        attrs: Vec::new(),
                    });
                    return (result, result_ty);
                }
                // `map.keys()`: the runtime copies the keys into a new list at the stride
                // Cranelift uses (one byte for `bool`, a word otherwise).
                if (self.native_release || self.wasm || callee == ".__map_for_keys")
                    && matches!(callee.as_str(), ".keys" | ".__map_for_keys")
                    && let [map] = args.as_slice()
                    && let MirOperand::Place(place) = &map.operand
                    && let Some(ty @ Ty::Map { .. }) = self.place_avo_ty(place)
                    && let Ty::Map { key, value } = &ty
                    && map_descriptor_attrs(self.value_layouts, self.enum_defs, value).is_some()
                {
                    let result = self.fresh_val();
                    let list_ty = ty_to_mlir(&Ty::List(key.clone()));
                    let stride = if **key == Ty::Bool { 1 } else { 8 };
                    let operands = vec![self.lower_operand(&map.operand, ops)];
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.map_keys".into(),
                        result: Some((result.clone(), list_ty.clone())),
                        operands,
                        attrs: vec![("stride".into(), MlirAttr::Int(stride))],
                    });
                    return (result, list_ty);
                }
                // Build a closure whose entry adapts the target to its indirect call ABI.
                if (self.native_release || self.wasm)
                    && let Some(target) = callee.strip_prefix("value.__closure$")
                    && let Some((captures, env)) = self.closure_env_attrs(args)
                {
                    let mut operands = Vec::with_capacity(args.len());
                    for (arg, ty) in args.iter().zip(&captures) {
                        let value = self.lower_operand(&arg.operand, ops);
                        if avocet_mir::needs_rc(ty) {
                            ops.push(MlirOp::AvocetDup {
                                value: value.0.clone(),
                                ty: value.1.clone(),
                                avocet_ty: ty.to_string(),
                            });
                        }
                        operands.push(value);
                    }
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.closure_new".into(),
                        result: Some((res.clone(), MlirType::AvocetObj)),
                        operands,
                        attrs: [
                            vec![("target".into(), MlirAttr::Str(target.to_string()))],
                            env,
                        ]
                        .concat(),
                    });
                    return (res, MlirType::AvocetObj);
                }
                if (self.native_release || self.wasm)
                    && callee == "value.__invoke"
                    && let Some(MirOperand::Place(closure)) = args.first().map(|a| &a.operand)
                    && let Some(Ty::Fn { params, ret }) = self.place_avo_ty(closure)
                    && fn_value_words(&params, &ret)
                    && params.len() + 1 == args.len()
                {
                    let mut operands = vec![self.lower_place_read(closure, ops)];
                    for (arg, ty) in args[1..].iter().zip(&params) {
                        let value = self.lower_operand(&arg.operand, ops);
                        let expected = ty_to_mlir(ty);
                        let value = self.coerce_type(value.0, &value.1, &expected, ops);
                        operands.push((value, expected));
                    }
                    let exts = params
                        .iter()
                        .map(|ty| {
                            if matches!(ty, Ty::I8 | Ty::I16 | Ty::I32) {
                                "s".to_string()
                            } else {
                                "z".to_string()
                            }
                        })
                        .collect();
                    let res_ty = expected_ty.cloned().unwrap_or_else(|| ty_to_mlir(&ret));
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.invoke".into(),
                        result: Some((res.clone(), res_ty.clone())),
                        operands,
                        attrs: vec![("exts".into(), MlirAttr::StrArray(exts))],
                    });
                    return (res, res_ty);
                }
                // `Some(x)` of a zero-niche optional (`Id<T>?`, `ffi.Ptr<T>?`) is `x` itself, as
                // in Cranelift (Week 97).
                if self.native_release
                    && callee == "Some"
                    && let [arg] = args.as_slice()
                    && matches!(expected_avo_ty, Some(Ty::Optional(inner))
                        if matches!(inner.named_type_name(), Some(avocet_ffi::FFI_PTR | "std.arena.Id")))
                {
                    return self.lower_operand(&arg.operand, ops);
                }
                // C calls and the callback built-ins (Week 95).
                if self.native_release
                    && let Some(value) = self.lower_native_ffi_call(callee, args, expected_ty, ops)
                {
                    return value;
                }
                // Python FFI dynamic bridge (`use py`, `py.*`, `py.Object`, `PyError`).
                if self.native_release
                    && let Some(value) =
                        self.lower_native_py_call(callee, args, expected_avo_ty, ops)
                {
                    return value;
                }
                // A tuple variant constructor allocates the enum box Cranelift's native path
                // allocates: the tag, then one word per payload; it dups heap payloads (Week 94).
                if self.native_release
                    && let Some((tag, payload_tys)) =
                        self.native_enum_variant(callee, args.len(), expected_avo_ty)
                {
                    let mut operands = Vec::with_capacity(args.len());
                    for (arg, ty) in args.iter().zip(payload_tys.iter()) {
                        let (value, value_ty) = self.lower_operand(&arg.operand, ops);
                        let value = self.coerce_none(&ty_to_mlir(ty), value, value_ty, ops);
                        if avocet_mir::needs_rc(ty) {
                            ops.push(MlirOp::AvocetDup {
                                value: value.0.clone(),
                                ty: value.1.clone(),
                                avocet_ty: ty.to_string(),
                            });
                        }
                        operands.push(value);
                    }
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.enum_new".into(),
                        result: Some((res.clone(), MlirType::AvocetObj)),
                        operands,
                        attrs: self.enum_box_attrs(callee, tag, &payload_tys),
                    });
                    return (res, MlirType::AvocetObj);
                }
                // `xs.push(v)` on every target. The other list mutations and the remaining method
                // rewrites below are native-specific or WASI-specific.
                if let Some((receiver, method, method_args)) =
                    Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && let Some(Ty::List(elem)) = self.place_avo_ty(&receiver)
                    && method == "push"
                    && let [arg] = method_args
                {
                    let (value, value_ty) = self.lower_operand(&arg.operand, ops);
                    let value = self.coerce_none(&ty_to_mlir(&elem), value, value_ty, ops);
                    // A shared list is copied before the push, as Cranelift's native path does
                    // for `xs.push(v)` (MIR inserts `make_unique` only for a `mut` argument).
                    let list_ty = Ty::List(elem.clone());
                    let list = self.lower_wasm_make_unique(&receiver, &list_ty, ops);
                    if avocet_mir::needs_rc(&elem) {
                        ops.push(MlirOp::AvocetDup {
                            value: value.0.clone(),
                            ty: value.1.clone(),
                            avocet_ty: elem.to_string(),
                        });
                    }
                    let attrs = self.list_push_attrs(&elem);
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.list_push".into(),
                        result: None,
                        operands: vec![list, value],
                        attrs,
                    });
                    return (self.emit_default_value(&MlirType::I64, ops), MlirType::I64);
                }
                if let Some((receiver, method, method_args)) =
                    Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && let Some(Ty::List(elem)) = self.place_avo_ty(&receiver)
                    && matches!(method, "insert" | "__pop" | "__remove" | "clear")
                {
                    let list_ty = Ty::List(elem.clone());
                    let list = self.lower_wasm_make_unique(&receiver, &list_ty, ops);
                    let attrs = self.list_mutation_attrs(&elem);
                    let ret_ty = expected_ty.cloned().unwrap_or_else(|| {
                        if matches!(method, "__pop" | "__remove") {
                            ty_to_mlir(&Ty::Optional(elem.clone()))
                        } else {
                            MlirType::I64
                        }
                    });
                    let operation = match method {
                        "insert" => {
                            let [index, value] = method_args else {
                                return (self.emit_default_value(&ret_ty, ops), ret_ty);
                            };
                            let index = self.lower_operand(&index.operand, ops);
                            let (value, value_ty) = self.lower_operand(&value.operand, ops);
                            let value = self.coerce_none(&ty_to_mlir(&elem), value, value_ty, ops);
                            let elem_ty = ty_to_mlir(&elem);
                            let value =
                                (self.coerce_type(value.0, &value.1, &elem_ty, ops), elem_ty);
                            if avocet_mir::needs_rc(&elem) {
                                ops.push(MlirOp::AvocetDup {
                                    value: value.0.clone(),
                                    ty: value.1.clone(),
                                    avocet_ty: elem.to_string(),
                                });
                            }
                            ("avocet.list_insert", vec![list, index, value], None)
                        }
                        "__remove" => {
                            let [index] = method_args else {
                                return (self.emit_default_value(&ret_ty, ops), ret_ty);
                            };
                            let index = self.lower_operand(&index.operand, ops);
                            let result = self.fresh_val();
                            (
                                "avocet.list_remove",
                                vec![list, index],
                                Some((result, ret_ty.clone())),
                            )
                        }
                        "__pop" => {
                            let result = self.fresh_val();
                            (
                                "avocet.list_pop",
                                vec![list],
                                Some((result, ret_ty.clone())),
                            )
                        }
                        "clear" => ("avocet.list_clear", vec![list], None),
                        _ => unreachable!(),
                    };
                    let (op_name, operands, result) = operation;
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: op_name.into(),
                        result: result.clone(),
                        operands,
                        attrs,
                    });
                    if let Some((value, ty)) = result {
                        return (value, ty);
                    }
                    return (self.emit_default_value(&ret_ty, ops), ret_ty);
                }
                // `xs.len()` on a list or map reads its length like the `.len` field (Week 93).
                if !self.fn_ret_tys.contains_key(callee)
                    && let Some((receiver, "len", [])) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && match self.place_avo_ty(&receiver) {
                        Some(Ty::List(_)) => !self.wasm,
                        Some(Ty::Map { .. }) => true,
                        _ => false,
                    }
                {
                    let len = MirPlace::Field {
                        base: Box::new(receiver),
                        field: "len".into(),
                    };
                    return self.lower_place_read(&len, ops);
                }
                // These compiler-internal operations are reached only after a cursor bounds check.
                if let (operation @ (".__utf8_byte" | ".__utf8_char"), [text, index]) =
                    (callee.as_str(), args.as_slice())
                {
                    let byte = operation == ".__utf8_byte";
                    let ty = if byte {
                        MlirType::I64
                    } else {
                        MlirType::AvocetStr
                    };
                    let res = self.fresh_val();
                    let text = self.lower_operand(&text.operand, ops);
                    let index = self.lower_operand(&index.operand, ops);
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: if byte {
                            "avocet.utf8_byte"
                        } else {
                            "avocet.utf8_char"
                        }
                        .into(),
                        result: Some((res.clone(), ty.clone())),
                        operands: vec![text, index],
                        attrs: vec![],
                    });
                    return (res, ty);
                }
                // A built-in `str` method calls the runtime function Cranelift's native path
                // calls; it borrows its arguments and returns a fresh value (Week 93).
                if !self.fn_ret_tys.contains_key(callee)
                    && let Some((receiver, method, method_args)) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && self.place_avo_ty(&receiver) == Some(Ty::Str)
                    && let Some((_, _, ret)) = crate::llvm_lower::str_method_sig(method)
                    && (!self.wasm
                        || matches!(
                            method,
                            "chars"
                                | "lines"
                                | "split"
                                | "trim"
                                | "trim_start"
                                | "trim_end"
                                | "replace"
                                | "contains"
                                | "starts_with"
                                | "ends_with"
                                | "__find"
                                | "repeat"
                                | "slice"
                                | "compare"
                                | "to_upper"
                                | "to_lower"
                                | "pad_left"
                                | "pad_right"
                                | "__is_int"
                                | "__to_int"
                                | "__is_float"
                                | "__to_float"
                        ))
                {
                    let mut operands = vec![self.lower_place_read(&receiver, ops)];
                    operands.extend(
                        method_args
                            .iter()
                            .map(|arg| self.lower_operand(&arg.operand, ops)),
                    );
                    let res_ty = match ret {
                        "ptr" => MlirType::AvocetStr,
                        "list" => MlirType::AvocetList,
                        "bool" => MlirType::I1,
                        "double" => MlirType::F64,
                        _ => MlirType::I64,
                    };
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.str_method".into(),
                        result: Some((res.clone(), res_ty.clone())),
                        operands,
                        attrs: vec![("method".into(), MlirAttr::Str(method.to_string()))],
                    });
                    return (res, res_ty);
                }
                // `parts.join(sep)` over `[str]` calls Cranelift's `avocet_str_join`; it borrows
                // the list and the separator and returns a fresh string.
                if !self.fn_ret_tys.contains_key(callee)
                    && let Some((receiver, "__join", [sep])) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && matches!(self.place_avo_ty(&receiver), Some(Ty::List(elem)) if *elem == Ty::Str)
                {
                    let operands = vec![
                        self.lower_place_read(&receiver, ops),
                        self.lower_operand(&sep.operand, ops),
                    ];
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.str_join".into(),
                        result: Some((res.clone(), MlirType::AvocetStr)),
                        operands,
                        attrs: Vec::new(),
                    });
                    return (res, MlirType::AvocetStr);
                }
                // Remaining native synchronous built-in methods, `std.time`, `std.json`, and
                // `CORE_FNS` system module calls (0.1.7-w8, LLVM-1 Stage 1).
                if self.native_release
                    && !self.fn_ret_tys.contains_key(callee)
                    && let Some(lowered) =
                        self.lower_native_sync_call(callee, args, expected_ty, expected_avo_ty, ops)
                {
                    return lowered;
                }
                // `Pool.new` / `Pool.with_capacity` on the native path: a pool that owns one
                // reference to each value and releases it as the element's layout says (Week 97).
                if self.native_release
                    && matches!(
                        callee.as_str(),
                        "std.arena.Pool.new" | "std.arena.Pool.with_capacity"
                    )
                    && let Some(elem) = expected_avo_ty.and_then(pool_elem)
                {
                    let cap = match args.first() {
                        Some(arg) => self.lower_operand(&arg.operand, ops),
                        None => (self.emit_default_value(&MlirType::I64, ops), MlirType::I64),
                    };
                    let mut attrs = pool_elem_attrs(self.value_layouts, self.enum_defs, elem)
                        .unwrap_or_default();
                    let op_name = if callee.ends_with(".with_capacity") {
                        "Pool.with_capacity"
                    } else {
                        "Pool.new"
                    };
                    attrs.push(("op".to_string(), MlirAttr::Str(op_name.to_string())));
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.pool_new".into(),
                        result: Some((res.clone(), MlirType::AvocetObj)),
                        operands: vec![cap],
                        attrs,
                    });
                    return (res, MlirType::AvocetObj);
                }
                // `std.arena.Pool<T>` methods as Cranelift's `ArenaOp`s lower them (Week 97).
                if self.native_release
                    && !self.fn_ret_tys.contains_key(callee)
                    && let Some((receiver, method, method_args)) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && matches!(
                        method,
                        "insert"
                            | "get"
                            | "set"
                            | "remove"
                            | "contains"
                            | "len"
                            | "is_empty"
                            | "clear"
                    )
                    && let Some(ty) = self.place_avo_ty(&receiver)
                    && let Some(elem) = pool_elem(&ty).cloned()
                {
                    let elem_ty = ty_to_mlir(&elem);
                    let mut operands = Vec::with_capacity(method_args.len() + 1);
                    for (i, arg) in method_args.iter().enumerate() {
                        let (value, value_ty) = self.lower_operand(&arg.operand, ops);
                        // The value argument of `insert(v)` and `set(id, v)`.
                        let is_value = (method, i) == ("insert", 0) || (method, i) == ("set", 1);
                        operands.push(if is_value {
                            (
                                self.coerce_type(value, &value_ty, &elem_ty, ops),
                                elem_ty.clone(),
                            )
                        } else {
                            (value, value_ty)
                        });
                    }
                    let pool = if matches!(method, "insert" | "set" | "remove" | "clear") {
                        self.lower_wasm_make_unique(&receiver, &ty, ops)
                    } else {
                        self.lower_place_read(&receiver, ops)
                    };
                    operands.insert(0, pool);
                    let attrs = pool_elem_attrs(self.value_layouts, self.enum_defs, &elem)
                        .unwrap_or_default();
                    let result_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: format!("avocet.pool.{method}"),
                        result: Some((res.clone(), result_ty.clone())),
                        operands,
                        attrs,
                    });
                    return (res, result_ty);
                }
                if self.wasm
                    && let Some((receiver, method, method_args)) =
                        Self::wasm_method(&self.wasm_named_receivers, callee, args)
                    && let Some(ty) = self.place_avo_ty(&receiver)
                {
                    let system = match (&ty, method) {
                        (Ty::Str, "starts_with" | "contains") => {
                            Some(format!("std.core.string.{method}"))
                        }
                        (Ty::Named { name, .. }, _)
                            if name == "std.time.Duration" || name == "std.time.Instant" =>
                        {
                            Some(format!("{name}.{method}"))
                        }
                        _ => None,
                    };
                    if let Some(system) = system {
                        let mut operands = vec![self.lower_place_read(&receiver, ops)];
                        operands.extend(
                            method_args
                                .iter()
                                .map(|arg| self.lower_operand(&arg.operand, ops)),
                        );
                        // The checked `i64` division, as in the native backends.
                        if system == "std.time.Duration.div"
                            && let [value, divisor] = operands.as_slice()
                        {
                            return self.lower_binop(
                                BinaryOp::Div,
                                value.clone(),
                                divisor.clone(),
                                [Some(true), Some(true)],
                                ops,
                            );
                        }
                        let res = self.fresh_val();
                        let ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.call_builtin".into(),
                            result: Some((res.clone(), ty.clone())),
                            operands,
                            attrs: vec![("callee".into(), MlirAttr::Str(system))],
                        });
                        return (res, ty);
                    }
                    if matches!(ty, Ty::List(_) | Ty::Str)
                        && method == "len"
                        && method_args.is_empty()
                    {
                        let input = self.lower_place_read(&receiver, ops);
                        let res = self.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.len".into(),
                            result: Some((res.clone(), MlirType::I64)),
                            operands: vec![input],
                            attrs: vec![],
                        });
                        return (res, MlirType::I64);
                    }
                    if let Ty::Named {
                        name,
                        args: type_args,
                        ..
                    } = &ty
                        && name == "std.arena.Pool"
                        && let [element] = type_args.as_slice()
                    {
                        let mut operands = method_args
                            .iter()
                            .map(|arg| self.lower_operand(&arg.operand, ops))
                            .collect::<Vec<_>>();
                        let pool = if matches!(method, "insert" | "set" | "remove" | "clear") {
                            self.lower_wasm_make_unique(&receiver, &ty, ops)
                        } else {
                            self.lower_place_read(&receiver, ops)
                        };
                        operands.insert(0, pool);
                        let result_ty = expected_ty.cloned().unwrap_or(MlirType::I64);
                        let res = self.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: format!("avocet.pool.{method}"),
                            result: Some((res.clone(), result_ty.clone())),
                            operands,
                            attrs: vec![
                                (
                                    "elem_rc".into(),
                                    MlirAttr::Bool(avocet_mir::needs_rc(element)),
                                ),
                                ("pool_ty".into(), MlirAttr::Str(ty.to_string())),
                            ],
                        });
                        return (res, result_ty);
                    }
                }
                let method_target = callee.strip_prefix('.').and_then(|name| {
                    let MirOperand::Place(receiver) = &args.first()?.operand else {
                        return None;
                    };
                    let ty = self.place_avo_ty(receiver)?;
                    // Monomorphized method bodies include the concrete receiver type;
                    // linked bodies use the receiver's spelling in the entry module.
                    if matches!(&ty, Ty::Named { name, args } if !args.is_empty() || name.contains('<'))
                    {
                        let linked = format!("{ty}.{name}");
                        if self.fn_ret_tys.contains_key(&linked) {
                            return Some(linked);
                        }
                        if self.fn_ret_tys.contains_key(name) {
                            return Some(name.to_string());
                        }
                    }
                    let type_name = ty.named_type_name()?;
                    let qualified = format!("{type_name}.{name}");
                    if self.fn_ret_tys.contains_key(&qualified) {
                        return Some(qualified);
                    }
                    // A trait method is named `<Gauge as Describe>.describe`: the one trait
                    // implementation of the type with this method (Week 97).
                    let prefix = format!("<{type_name} as ");
                    let suffix = format!(">.{name}");
                    let mut impls = self
                        .fn_ret_tys
                        .keys()
                        .filter(|key| key.starts_with(&prefix) && key.ends_with(&suffix));
                    match (impls.next(), impls.next()) {
                        (Some(only), None) => Some(only.clone()),
                        _ => Some(qualified),
                    }
                });
                let callee = method_target.as_ref().unwrap_or(callee);
                let local_call = self.fn_ret_tys.contains_key(callee);
                let lowered_args: Vec<(MlirValue, MlirType)> = args
                    .iter()
                    .enumerate()
                    .map(|(i, a)| {
                        let by_slot = self.wasm
                            || self.native_release
                                && matches!(a.operand, MirOperand::Place(_))
                                && !self.direct_lists.contains(&(callee.clone(), i));
                        if by_slot && local_call && a.pass_by_mut {
                            self.lower_wasm_mut_arg(a, ops)
                        } else {
                            self.lower_operand(&a.operand, ops)
                        }
                    })
                    .collect();

                // Dedicated `avocet` dialect calls (RFC-0003 §2 & §5.2):
                if callee == "std.par.map" || callee == "std.par.zip_map" {
                    let res_ty = expected_ty
                        .cloned()
                        .unwrap_or_else(|| MlirType::TensorDyn(Box::new(MlirType::F32)));
                    let kernel_body =
                        self.par_lambdas
                            .get(&span)
                            .cloned()
                            .map(|(lparams, lbody)| {
                                self.lower_par_kernel_lambda(&lparams, &lbody, span, ops)
                            });
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetParMap {
                        result: res.clone(),
                        inputs: lowered_args,
                        result_ty: res_ty.clone(),
                        kernel_desc: callee.clone(),
                        kernel_body,
                    });
                    return (res, res_ty);
                }
                if callee == "std.par.reduce" {
                    let res_ty = expected_ty.cloned().unwrap_or(MlirType::F32);
                    let input = lowered_args.first().cloned().unwrap_or_else(|| {
                        let z = self.emit_default_value(&MlirType::AvocetList, ops);
                        (z, MlirType::AvocetList)
                    });
                    let init = lowered_args.get(1).cloned().unwrap_or_else(|| {
                        let z = self.emit_default_value(&res_ty, ops);
                        (z, res_ty.clone())
                    });
                    let kernel_body =
                        self.par_lambdas
                            .get(&span)
                            .cloned()
                            .map(|(lparams, lbody)| {
                                self.lower_par_kernel_lambda(&lparams, &lbody, span, ops)
                            });
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetParReduce {
                        result: res.clone(),
                        input,
                        init,
                        result_ty: res_ty.clone(),
                        op_desc: callee.clone(),
                        kernel_body,
                    });
                    return (res, res_ty);
                }
                if callee == "task.scope" {
                    let res_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetTaskScope {
                        result: Some((res.clone(), res_ty.clone())),
                        args: lowered_args,
                    });
                    return (res, res_ty);
                }
                if callee == ".spawn" || callee.ends_with(".spawn") {
                    let res = self.fresh_val();
                    ops.push(MlirOp::AvocetTaskSpawn {
                        result: res.clone(),
                        args: lowered_args,
                    });
                    return (res, MlirType::AvocetTaskHandle);
                }

                // Known user function in this module -> standard `func.call @callee(...)`
                if let Some(known_ret) = self.fn_ret_tys.get(callee) {
                    match known_ret {
                        Some(rty) => {
                            let res = self.fresh_val();
                            ops.push(MlirOp::FuncCall {
                                result: Some((res.clone(), rty.clone())),
                                callee: callee.clone(),
                                args: lowered_args,
                            });
                            return (res, rty.clone());
                        }
                        None => {
                            ops.push(MlirOp::FuncCall {
                                result: None,
                                callee: callee.clone(),
                                args: lowered_args,
                            });
                            let unit_v = self.emit_default_value(&MlirType::I64, ops);
                            return (unit_v, MlirType::I64);
                        }
                    }
                }

                // WASM formats an integer from its 64-bit word, and an `i32` word does not say
                // whether it holds a `u32`: widen narrow integers with their signedness first.
                let mut lowered_args = lowered_args;
                let mut box_attrs = Vec::new();
                if self.wasm {
                    let tagged = |payload: &Ty| (vec![payload.clone()], expected_avo_ty);
                    // `Some`/`Ok`/`Err` own their argument; an enum constructor borrows its
                    // arguments, so it dups the heap payloads it stores, as on native targets.
                    let mut borrows_payloads = false;
                    let (payload_tys, tagged_ty) = match (callee.as_str(), expected_avo_ty) {
                        ("Some", Some(Ty::Optional(inner))) => tagged(inner),
                        ("Ok", Some(Ty::Result { ok, .. })) => tagged(ok),
                        ("Err", Some(Ty::Result { err, .. })) => tagged(err),
                        _ => self
                            .enum_variant_payloads(callee, args.len(), expected_avo_ty)
                            .map_or_else(Default::default, |(_, tys, _)| {
                                borrows_payloads = true;
                                (tys, None)
                            }),
                    };
                    // One payload is at the same offset in a tagged box and in an enum box; the
                    // tagged box has the size of its widest payload.
                    if let Ok(mut layout) = self.value_layouts.enum_box_layout(&payload_tys) {
                        if let Some(Ok(size)) =
                            tagged_ty.map(|ty| self.value_layouts.tagged_box_size(ty))
                        {
                            layout.size = size;
                        }
                        box_attrs = layout_attrs(&layout);
                    }
                    for (lowered, ty) in lowered_args.iter_mut().zip(&payload_tys) {
                        let (value, value_ty) = lowered.clone();
                        *lowered = self.coerce_none(&ty_to_mlir(ty), value, value_ty, ops);
                        if borrows_payloads && avocet_mir::needs_rc(ty) {
                            ops.push(MlirOp::AvocetDup {
                                value: lowered.0.clone(),
                                ty: lowered.1.clone(),
                                avocet_ty: ty.to_string(),
                            });
                        }
                    }
                }
                if self.wasm && matches!(callee.as_str(), "$print" | "$println") {
                    for (arg, lowered) in args.iter().zip(lowered_args.iter_mut()) {
                        let (value, ty) = lowered.clone();
                        if matches!(ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
                            && let Some(signed) = self.operand_signed(&arg.operand)
                        {
                            let wide =
                                self.coerce_int(value, &ty, &MlirType::I64, Some(signed), ops);
                            *lowered = (wide, MlirType::I64);
                        }
                    }
                }

                // External / builtin call (`Ok`, `Err`, `Some`, `print`, `std.*`).
                let res_ty = expected_ty.cloned().unwrap_or(MlirType::AvocetObj);
                let res = self.fresh_val();
                let mut attrs = vec![("callee".to_string(), MlirAttr::Str(callee.clone()))];
                attrs.extend(box_attrs);
                if self.native_release
                    && matches!(callee.as_str(), "Some" | "Ok" | "Err")
                    && let Some(dest_ty) = expected_avo_ty
                    && let Ok(box_size) = self.value_layouts.tagged_box_size(dest_ty)
                    && box_size != 16
                {
                    attrs.push(("box_size".to_string(), MlirAttr::Int(box_size as i64)));
                }
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.call_builtin".to_string(),
                    result: Some((res.clone(), res_ty.clone())),
                    operands: lowered_args,
                    attrs,
                });
                (res, res_ty)
            }
        }
    }

    /// Narrow arithmetic must check the mathematical result before narrowing the representation.
    /// Two signed or unsigned operands of at most 32 bits fit in a 64-bit product; for an unsigned
    /// product with the top bit set, the signed range check also rejects it (the minimum is zero).
    fn lower_wasm_narrow_binop(
        &mut self,
        op: BinaryOp,
        (lhs, lhs_ty): (MlirValue, MlirType),
        (rhs, rhs_ty): (MlirValue, MlirType),
        target: &Ty,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let signed = int_signed(target);
        let lhs = self.coerce_int(lhs, &lhs_ty, &MlirType::I64, signed, ops);
        let rhs = self.coerce_int(rhs, &rhs_ty, &MlirType::I64, signed, ops);
        let (wide, _) = self.lower_binop(
            op,
            (lhs, MlirType::I64),
            (rhs, MlirType::I64),
            [signed; 2],
            ops,
        );
        self.check_wasm_narrow_result(wide, target, ops)
    }

    // Memory loads are unsigned byte/halfword loads in the WASM encoder. Recover the
    // signed language value without changing the slot type or function ABI.
    fn normalize_wasm_signed_load(
        &mut self,
        value: MlirValue,
        ty: &MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> MlirValue {
        let wide = self.coerce_int(value, ty, &MlirType::I64, Some(true), ops);
        self.coerce_type(wide, &MlirType::I64, ty, ops)
    }

    /// RFC-0022 `<<`/`>>` with the `E3024` count check. WASM shifts 64-bit words: each
    /// operand widens with its signedness, so the check sees the count's value, and the
    /// result narrows back to `result_ty`.
    fn lower_checked_shift(
        &mut self,
        shl: bool,
        (lv, lty): (MlirValue, MlirType),
        (rv, rty): (MlirValue, MlirType),
        (left_ty, right_ty): (&Ty, &Ty),
        result_ty: MlirType,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let (lv, lty, rv, rty, shift_ty) = if self.wasm {
            let lv = self.coerce_int(lv, &lty, &MlirType::I64, int_signed(left_ty), ops);
            let rv = self.coerce_int(rv, &rty, &MlirType::I64, int_signed(right_ty), ops);
            (lv, MlirType::I64, rv, MlirType::I64, MlirType::I64)
        } else {
            (lv, lty, rv, rty, result_ty.clone())
        };
        let res = self.fresh_val();
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.checked_shift".into(),
            result: Some((res.clone(), shift_ty.clone())),
            operands: vec![(lv, lty), (rv, rty)],
            attrs: vec![
                (
                    "operation".into(),
                    MlirAttr::Str(if shl { "shl" } else { "shr" }.into()),
                ),
                ("value_type".into(), MlirAttr::Str(left_ty.to_string())),
                ("count_type".into(), MlirAttr::Str(right_ty.to_string())),
                ("width".into(), MlirAttr::Int(i64::from(int_width(left_ty)))),
            ],
        });
        if shift_ty == result_ty {
            return (res, result_ty);
        }
        let narrow = self.coerce_type(res, &shift_ty, &result_ty, ops);
        (narrow, result_ty)
    }

    fn check_wasm_narrow_result(
        &mut self,
        value: MlirValue,
        target: &Ty,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let (min, max) = target.narrow_int_range().expect("narrow integer required");
        for (bound, pred) in [(min, CmpIPred::Sge), (max, CmpIPred::Sle)] {
            self.int_range_assert(&value, bound, pred, target, ops);
        }
        let ty = ty_to_mlir(target);
        let value = self.coerce_type(value, &MlirType::I64, &ty, ops);
        (value, ty)
    }

    fn int_range_assert(
        &mut self,
        value: &MlirValue,
        bound: i64,
        pred: CmpIPred,
        target: &Ty,
        ops: &mut Vec<MlirOp>,
    ) {
        let limit = self.fresh_val();
        ops.push(MlirOp::ConstInt {
            result: limit.clone(),
            value: bound,
            ty: MlirType::I64,
        });
        let valid = self.fresh_val();
        ops.push(MlirOp::CmpI {
            result: valid.clone(),
            pred,
            lhs: value.clone(),
            rhs: limit,
            ty: MlirType::I64,
        });
        ops.push(MlirOp::AvocetAssert {
            cond: valid,
            contract_kind: "integer_overflow".into(),
            expr_text: format!("result fits {target}"),
        });
    }

    /// `signs` tells whether each integer operand is signed, when its type is known, so an
    /// operand narrower than the other is widened as Cranelift holds it (Week 95).
    fn lower_binop(
        &mut self,
        op: BinaryOp,
        (lv, lty): (MlirValue, MlirType),
        (rv, rty): (MlirValue, MlirType),
        signs: [Option<bool>; 2],
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        if op == BinaryOp::Add && lty == MlirType::AvocetStr && rty == MlirType::AvocetStr {
            let res = self.fresh_val();
            ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.str_concat".into(),
                result: Some((res.clone(), MlirType::AvocetStr)),
                operands: vec![(lv, lty), (rv, rty)],
                attrs: vec![],
            });
            return (res, MlirType::AvocetStr);
        }
        let is_float = matches!(lty, MlirType::F32 | MlirType::F64)
            || matches!(rty, MlirType::F32 | MlirType::F64);
        match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                if is_float {
                    let fty = if matches!(lty, MlirType::F32) && matches!(rty, MlirType::F32) {
                        MlirType::F32
                    } else {
                        MlirType::F64
                    };
                    let lhs = self.coerce_type(lv, &lty, &fty, ops);
                    let rhs = self.coerce_type(rv, &rty, &fty, ops);
                    let fop = match op {
                        BinaryOp::Add => ArithFloatBinOp::AddF,
                        BinaryOp::Sub => ArithFloatBinOp::SubF,
                        BinaryOp::Mul => ArithFloatBinOp::MulF,
                        BinaryOp::Div | BinaryOp::Mod => ArithFloatBinOp::DivF,
                        _ => unreachable!(),
                    };
                    let res = self.fresh_val();
                    ops.push(MlirOp::ArithFloatBin {
                        result: res.clone(),
                        op: fop,
                        lhs,
                        rhs,
                        ty: fty.clone(),
                    });
                    (res, fty)
                } else {
                    let ity = ensure_int_ty(&lty);
                    let lhs = self.coerce_int(lv, &lty, &ity, signs[0], ops);
                    let rhs = self.coerce_int(rv, &rty, &ity, signs[1], ops);
                    if (self.wasm || self.native_release) && ity == MlirType::I64 {
                        let res = self.fresh_val();
                        let operation = match op {
                            BinaryOp::Add => "add",
                            BinaryOp::Sub => "sub",
                            BinaryOp::Mul => "mul",
                            BinaryOp::Div => "div",
                            BinaryOp::Mod => "rem",
                            _ => unreachable!(),
                        };
                        let signed = signs[0].or(signs[1]).unwrap_or(true);
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.checked_int".into(),
                            result: Some((res.clone(), ity.clone())),
                            operands: vec![(lhs, ity.clone()), (rhs, ity.clone())],
                            attrs: vec![
                                ("operation".into(), MlirAttr::Str(operation.into())),
                                ("signed".into(), MlirAttr::Bool(signed)),
                            ],
                        });
                        return (res, ity);
                    }
                    let iop = match op {
                        BinaryOp::Add => ArithIntBinOp::AddI,
                        BinaryOp::Sub => ArithIntBinOp::SubI,
                        BinaryOp::Mul => ArithIntBinOp::MulI,
                        BinaryOp::Div => ArithIntBinOp::DivSI,
                        BinaryOp::Mod => ArithIntBinOp::RemSI,
                        _ => unreachable!(),
                    };
                    let res = self.fresh_val();
                    ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: iop,
                        lhs,
                        rhs,
                        ty: ity.clone(),
                    });
                    (res, ity)
                }
            }
            BinaryOp::BitAnd
            | BinaryOp::BitXor
            | BinaryOp::BitOr
            | BinaryOp::Shl
            | BinaryOp::Shr => {
                let ity = ensure_int_ty(&lty);
                let lhs = self.coerce_int(lv, &lty, &ity, signs[0], ops);
                let rhs = self.coerce_int(rv, &rty, &ity, signs[1], ops);
                let iop = match op {
                    BinaryOp::BitAnd => ArithIntBinOp::AndI,
                    BinaryOp::BitXor => ArithIntBinOp::XorI,
                    BinaryOp::BitOr => ArithIntBinOp::OrI,
                    BinaryOp::Shl => ArithIntBinOp::ShlI,
                    BinaryOp::Shr if signs[0] == Some(false) => ArithIntBinOp::ShRUI,
                    BinaryOp::Shr => ArithIntBinOp::ShRSI,
                    _ => unreachable!(),
                };
                let result = self.fresh_val();
                ops.push(MlirOp::ArithIntBin {
                    result: result.clone(),
                    op: iop,
                    lhs,
                    rhs,
                    ty: ity.clone(),
                });
                (result, ity)
            }
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => {
                let res = self.fresh_val();
                if is_float {
                    let fty = if matches!(lty, MlirType::F32) && matches!(rty, MlirType::F32) {
                        MlirType::F32
                    } else {
                        MlirType::F64
                    };
                    let lhs = self.coerce_type(lv, &lty, &fty, ops);
                    let rhs = self.coerce_type(rv, &rty, &fty, ops);
                    let pred = match op {
                        BinaryOp::Eq => CmpFPred::Oeq,
                        BinaryOp::Ne if self.native_release => CmpFPred::Une,
                        BinaryOp::Ne => CmpFPred::One,
                        BinaryOp::Lt => CmpFPred::Olt,
                        BinaryOp::Le => CmpFPred::Ole,
                        BinaryOp::Gt => CmpFPred::Ogt,
                        BinaryOp::Ge => CmpFPred::Oge,
                        _ => unreachable!(),
                    };
                    ops.push(MlirOp::CmpF {
                        result: res.clone(),
                        pred,
                        lhs,
                        rhs,
                        ty: fty,
                    });
                } else if self.native_release
                    && (lty == MlirType::I128 || rty == MlirType::I128)
                    && matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                {
                    // `Id<T>` and `Id<T>?` compare as `i128` words; `none` is 0 (Week 97).
                    let mut word = |value: MlirValue, ty: &MlirType, ops: &mut Vec<MlirOp>| {
                        if *ty == MlirType::I128 {
                            return value;
                        }
                        let zero = self.fresh_val();
                        ops.push(MlirOp::ConstInt {
                            result: zero.clone(),
                            value: 0,
                            ty: MlirType::I128,
                        });
                        zero
                    };
                    let lhs = word(lv, &lty, ops);
                    let rhs = word(rv, &rty, ops);
                    ops.push(MlirOp::CmpI {
                        result: res.clone(),
                        pred: if matches!(op, BinaryOp::Eq) {
                            CmpIPred::Eq
                        } else {
                            CmpIPred::Ne
                        },
                        lhs,
                        rhs,
                        ty: MlirType::I128,
                    });
                } else if matches!(
                    lty,
                    MlirType::I1 | MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::I64
                ) {
                    let rhs = self.coerce_int(rv, &rty, &lty, signs[1], ops);
                    let (lv, rhs, lty) = if signs[0] == Some(false)
                        && matches!(
                            op,
                            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
                        ) {
                        let lv = self.coerce_int(lv, &lty, &MlirType::I64, Some(false), ops);
                        let rhs = self.coerce_int(rhs, &lty, &MlirType::I64, Some(false), ops);
                        let bias = self.fresh_val();
                        ops.push(MlirOp::ConstInt {
                            result: bias.clone(),
                            value: i64::MIN,
                            ty: MlirType::I64,
                        });
                        let mut flip = |value| {
                            let result = self.fresh_val();
                            ops.push(MlirOp::ArithIntBin {
                                result: result.clone(),
                                op: ArithIntBinOp::XorI,
                                lhs: value,
                                rhs: bias.clone(),
                                ty: MlirType::I64,
                            });
                            result
                        };
                        (flip(lv), flip(rhs), MlirType::I64)
                    } else {
                        (lv, rhs, lty)
                    };
                    let pred = match op {
                        BinaryOp::Eq => CmpIPred::Eq,
                        BinaryOp::Ne => CmpIPred::Ne,
                        BinaryOp::Lt => CmpIPred::Slt,
                        BinaryOp::Le => CmpIPred::Sle,
                        BinaryOp::Gt => CmpIPred::Sgt,
                        BinaryOp::Ge => CmpIPred::Sge,
                        _ => unreachable!(),
                    };
                    ops.push(MlirOp::CmpI {
                        result: res.clone(),
                        pred,
                        lhs: lv,
                        rhs,
                        ty: lty,
                    });
                } else {
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "avocet.cmp_eq".to_string(),
                        result: Some((res.clone(), MlirType::I1)),
                        operands: vec![(lv, lty), (rv, rty)],
                        attrs: vec![("op".to_string(), MlirAttr::Str(format!("{op:?}")))],
                    });
                }
                (res, MlirType::I1)
            }
            BinaryOp::And | BinaryOp::Or => {
                let lhs = self.coerce_type(lv, &lty, &MlirType::I1, ops);
                let rhs = self.coerce_type(rv, &rty, &MlirType::I1, ops);
                let res = self.fresh_val();
                let iop = if matches!(op, BinaryOp::And) {
                    ArithIntBinOp::AndI
                } else {
                    ArithIntBinOp::OrI
                };
                ops.push(MlirOp::ArithIntBin {
                    result: res.clone(),
                    op: iop,
                    lhs,
                    rhs,
                    ty: MlirType::I1,
                });
                (res, MlirType::I1)
            }
            BinaryOp::Coalesce => {
                let res_ty = rty.clone();
                let lhs = if self.wasm {
                    (lv, lty)
                } else {
                    (self.coerce_type(lv, &lty, &res_ty, ops), res_ty.clone())
                };
                let res = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.coalesce".to_string(),
                    result: Some((res.clone(), res_ty.clone())),
                    operands: vec![lhs, (rv, rty)],
                    attrs: Vec::new(),
                });
                (res, res_ty)
            }
        }
    }

    /// Lowers a contract condition string (`amount > 0`, `a.len == b.len`, `balance >= amount`, etc.)
    /// into an `i1` SSA value using concrete `arith.cmpi` when possible, or `avocet.contract_cond`
    /// as a general fallback for compound expressions.
    fn lower_contract_condition(
        &mut self,
        expr: &str,
        condition: Option<&HirExpr>,
        ops: &mut Vec<MlirOp>,
    ) -> MlirValue {
        let trimmed = expr.trim();
        // The predicates below are signed; the typed lowering orders unsigned operands.
        let unsigned_order = matches!(
            condition.map(|condition| &condition.kind),
            Some(HirExprKind::Binary {
                op: BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge,
                left,
                ..
            }) if int_signed(&left.ty) == Some(false)
        );
        let cmp_ops = [
            ("==", CmpIPred::Eq),
            ("!=", CmpIPred::Ne),
            (">=", CmpIPred::Sge),
            ("<=", CmpIPred::Sle),
            (">", CmpIPred::Sgt),
            ("<", CmpIPred::Slt),
        ];
        for (sym, pred) in cmp_ops {
            if let Some((lhs_s, rhs_s)) = trimmed.split_once(sym) {
                let lhs_s = lhs_s.trim();
                let rhs_s = rhs_s.trim();
                // Avoid splitting inside compound expressions containing `and`/`or`/`+`/`-`
                if !unsigned_order
                    && !lhs_s.contains(' ')
                    && !rhs_s.contains(' ')
                    && let Some((lv, lty)) = self.try_lower_simple_contract_atom(lhs_s, ops)
                    && let Some((rv, rty)) = self.try_lower_simple_contract_atom(rhs_s, ops)
                    && matches!(
                        lty,
                        MlirType::I1 | MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::I64
                    )
                {
                    let rv_coerced = self.coerce_type(rv, &rty, &lty, ops);
                    let res = self.fresh_val();
                    ops.push(MlirOp::CmpI {
                        result: res.clone(),
                        pred,
                        lhs: lv,
                        rhs: rv_coerced,
                        ty: lty,
                    });
                    return res;
                }
            }
        }

        if let Some(condition) = condition
            && let Some(value) = self.lower_hir_condition(condition, ops)
        {
            return value;
        }
        let res = self.fresh_val();
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.contract_cond".to_string(),
            result: Some((res.clone(), MlirType::I1)),
            operands: Vec::new(),
            attrs: vec![("expr".to_string(), MlirAttr::Str(trimmed.to_string()))],
        });
        res
    }

    /// Lowers the typed condition of a `requires`/`ensures` clause to an `i1`, or `None` (and
    /// no operations) when it uses a form without a lowering here: literals, parameters,
    /// `result`, record fields, `str.len`, arithmetic, comparisons, `and`/`or`/`not` and
    /// negation are lowered. Native Release also reads named entry snapshots. Integer
    /// `/` and `%` keep their zero-divisor checks.
    fn lower_hir_condition(&mut self, expr: &HirExpr, ops: &mut Vec<MlirOp>) -> Option<MlirValue> {
        let mut scratch = Vec::new();
        let saved = self.next_ssa;
        match self.lower_hir_contract_expr(expr, &mut scratch) {
            Some((value, MlirType::I1)) => {
                self.drop_contract_strings(&mut scratch);
                ops.extend(scratch);
                Some(value)
            }
            _ => {
                self.next_ssa = saved;
                self.contract_strings.clear();
                None
            }
        }
    }

    fn lower_native_numeric_convert(
        &mut self,
        value: (MlirValue, MlirType),
        target: &Ty,
        from_u64: bool,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let result_ty = if target.is_int() {
            MlirType::I64
        } else {
            ty_to_mlir(target)
        };
        let result = self.fresh_val();
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.numeric_convert".into(),
            result: Some((result.clone(), result_ty.clone())),
            operands: vec![value],
            attrs: vec![
                ("target".into(), MlirAttr::Type(ty_to_mlir(target))),
                (
                    "unsigned".into(),
                    MlirAttr::Bool(int_signed(target) == Some(false)),
                ),
                ("from_u64".into(), MlirAttr::Bool(from_u64)),
            ],
        });
        (result, result_ty)
    }

    fn drop_contract_strings(&mut self, ops: &mut Vec<MlirOp>) {
        for text in std::mem::take(&mut self.contract_strings) {
            self.emit_value_drop(text, MlirType::AvocetStr, &Ty::Str, ops);
        }
    }

    fn capture_old(&mut self, inner: &HirExpr, place: &MirPlace, ops: &mut Vec<MlirOp>) -> bool {
        let mut scratch = Vec::new();
        self.capturing_old = true;
        let value = self.lower_hir_contract_expr(inner, &mut scratch);
        self.capturing_old = false;
        let Some((value, ty)) = value else {
            self.contract_strings.clear();
            return false;
        };
        // Hold a separate reference so the body's ordinary COW preserves the entry value.
        if avocet_mir::needs_rc(&inner.ty) {
            scratch.push(MlirOp::AvocetDup {
                value: value.clone(),
                ty: ty.clone(),
                avocet_ty: inner.ty.to_string(),
            });
        }
        self.write_place(place, value, ty, &mut scratch);
        self.drop_contract_strings(&mut scratch);
        ops.extend(scratch);
        true
    }

    fn lower_hir_contract_expr(
        &mut self,
        expr: &HirExpr,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        match &expr.kind {
            HirExprKind::IntLit(text) => {
                let value = literal_word(text);
                let res = self.fresh_val();
                ops.push(MlirOp::ConstInt {
                    result: res.clone(),
                    value,
                    ty: MlirType::I64,
                });
                Some((res, MlirType::I64))
            }
            HirExprKind::FloatLit(text) => {
                let ty = ty_to_mlir(&expr.ty);
                if !matches!(ty, MlirType::F32 | MlirType::F64) {
                    return None;
                }
                let res = self.fresh_val();
                ops.push(MlirOp::ConstFloat {
                    result: res.clone(),
                    raw: text.replace('_', ""),
                    ty: ty.clone(),
                });
                Some((res, ty))
            }
            HirExprKind::BoolLit(value) => {
                let res = self.fresh_val();
                ops.push(MlirOp::ConstBool {
                    result: res.clone(),
                    value: *value,
                });
                Some((res, MlirType::I1))
            }
            HirExprKind::StringLit(value) if self.native_release => {
                Some(self.lower_operand(&MirOperand::ConstStr(value.clone()), ops))
            }
            HirExprKind::NoneLit if self.native_release => {
                let ty = ty_to_mlir(&expr.ty);
                Some(self.lower_typed_operand(&MirOperand::ConstNone, Some(&ty), ops))
            }
            HirExprKind::ConstRef { name, .. } => {
                let (_, _, literal) = self.const_literals.iter().find(|(n, ..)| n == name)?;
                Some(self.lower_operand(&literal.clone(), ops))
            }
            HirExprKind::Local(id) if self.invariant_record.is_some() => {
                self.invariant_field(id.0, ops)
            }
            // In an invariant, locals name fields of the checked record, not function locals.
            // A nested field needs a dedicated projection; never resolve it against this function.
            HirExprKind::Field { .. } if self.wasm && self.invariant_record.is_some() => None,
            HirExprKind::Old { .. } if self.capturing_old => None,
            HirExprKind::ResultRef if self.capturing_old => None,
            HirExprKind::Field { base, field, .. }
                if self.native_release
                    && self.invariant_record.is_none()
                    && field == "len"
                    && base.ty == Ty::Str
                    && self.hir_contract_place(base).is_none() =>
            {
                let base = self.lower_hir_contract_expr(base, ops)?;
                let result = self.fresh_val();
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.len".into(),
                    result: Some((result.clone(), MlirType::I64)),
                    operands: vec![base],
                    attrs: Vec::new(),
                });
                Some((result, MlirType::I64))
            }
            HirExprKind::Local(_)
            | HirExprKind::ResultRef
            | HirExprKind::Old { .. }
            | HirExprKind::Field { .. } => {
                let place = self.hir_contract_place(expr)?;
                if let MirPlace::Field { base, field } = &place {
                    let base_ty = self.place_avo_ty(base)?;
                    let known = self.field_offset(&base_ty, field).is_some()
                        || field == "len"
                            && (base_ty == Ty::Str
                                || self.native_release
                                    && matches!(base_ty, Ty::List(_) | Ty::Map { .. }));
                    if !known {
                        return None;
                    }
                }
                let (value, ty) = self.lower_place_read(&place, ops);
                Some((value, ty))
            }
            HirExprKind::Unary { op, operand } => {
                let (value, ty) = self.lower_hir_contract_expr(operand, ops)?;
                if self.native_release && *op == UnaryOp::BitNot && ty == MlirType::I64 {
                    let mask = match operand.ty {
                        Ty::U8 => i64::from(u8::MAX),
                        Ty::U16 => i64::from(u16::MAX),
                        Ty::U32 => i64::from(u32::MAX),
                        _ => -1,
                    };
                    let bits = self.fresh_val();
                    let res = self.fresh_val();
                    ops.push(MlirOp::ConstInt {
                        result: bits.clone(),
                        value: mask,
                        ty: ty.clone(),
                    });
                    ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: ArithIntBinOp::XorI,
                        lhs: value,
                        rhs: bits,
                        ty: ty.clone(),
                    });
                    return Some((res, ty));
                }
                if *op == UnaryOp::Neg && matches!(ty, MlirType::F32 | MlirType::F64) {
                    if self.native_release {
                        let res = self.fresh_val();
                        ops.push(MlirOp::AvocetGeneric {
                            op_name: "avocet.float_neg".into(),
                            result: Some((res.clone(), ty.clone())),
                            operands: vec![(value, ty.clone())],
                            attrs: Vec::new(),
                        });
                        return Some((res, ty));
                    }
                    let zero = self.fresh_val();
                    ops.push(MlirOp::ConstFloat {
                        result: zero.clone(),
                        raw: "0.0".to_string(),
                        ty: ty.clone(),
                    });
                    let res = self.fresh_val();
                    ops.push(MlirOp::ArithFloatBin {
                        result: res.clone(),
                        op: ArithFloatBinOp::SubF,
                        lhs: zero,
                        rhs: value,
                        ty: ty.clone(),
                    });
                    return Some((res, ty));
                }
                let (rhs_op, lhs) = match (op, &ty) {
                    (UnaryOp::Not, MlirType::I1) => (ArithIntBinOp::XorI, (true, MlirType::I1)),
                    (UnaryOp::Neg, MlirType::I64) => (ArithIntBinOp::SubI, (false, MlirType::I64)),
                    _ => return None,
                };
                let konst = self.fresh_val();
                ops.push(match lhs {
                    (true, _) => MlirOp::ConstBool {
                        result: konst.clone(),
                        value: true,
                    },
                    (false, ty) => MlirOp::ConstInt {
                        result: konst.clone(),
                        value: 0,
                        ty,
                    },
                });
                if *op == UnaryOp::Neg && (self.native_release || self.wasm) {
                    let signed = int_signed(&operand.ty);
                    let (konst, value) =
                        self.guard_contract_int_operands(BinaryOp::Sub, konst, value, ops);
                    let (res, ty) = self.lower_binop(
                        BinaryOp::Sub,
                        (konst, ty.clone()),
                        (value, ty),
                        [signed; 2],
                        ops,
                    );
                    if let Some((min, max)) = expr.ty.narrow_int_range() {
                        self.int_range_assert(&res, min, CmpIPred::Sge, &expr.ty, ops);
                        self.int_range_assert(&res, max, CmpIPred::Sle, &expr.ty, ops);
                    }
                    return Some((res, ty));
                }
                let res = self.fresh_val();
                let (l, r) = if rhs_op == ArithIntBinOp::XorI {
                    (value, konst)
                } else {
                    (konst, value)
                };
                ops.push(MlirOp::ArithIntBin {
                    result: res.clone(),
                    op: rhs_op,
                    lhs: l,
                    rhs: r,
                    ty: ty.clone(),
                });
                Some((res, ty))
            }
            HirExprKind::Call {
                callee: avocet_hir::HirCallee::BuiltinCast(target),
                args,
            } if self.native_release => {
                let [arg] = args.as_slice() else {
                    return None;
                };
                let (mut value, ty) = self.lower_hir_contract_expr(arg, ops)?;
                if let Some(guard) = self.contract_guard.clone() {
                    let zero = self.emit_default_value(&ty, ops);
                    let safe = self.fresh_val();
                    ops.push(MlirOp::AvocetGeneric {
                        op_name: "arith.select".into(),
                        result: Some((safe.clone(), ty.clone())),
                        operands: vec![
                            (guard, MlirType::I1),
                            (value, ty.clone()),
                            (zero, ty.clone()),
                        ],
                        attrs: Vec::new(),
                    });
                    value = safe;
                }
                Some(self.lower_native_numeric_convert((value, ty), target, arg.ty == Ty::U64, ops))
            }
            HirExprKind::Binary { op, left, right } => {
                // This lowering evaluates both operands. Preserve short-circuit semantics by
                // rejecting logical invariants until they have control-flow lowering.
                if self.wasm
                    && self.invariant_record.is_some()
                    && matches!(op, BinaryOp::And | BinaryOp::Or)
                {
                    return None;
                }
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne) {
                    let left_none = matches!(left.kind, HirExprKind::NoneLit);
                    let right_none = matches!(right.kind, HirExprKind::NoneLit);
                    if left_none && right_none {
                        let res = self.fresh_val();
                        ops.push(MlirOp::ConstBool {
                            result: res.clone(),
                            value: *op == BinaryOp::Eq,
                        });
                        return Some((res, MlirType::I1));
                    }
                    if left_none || right_none {
                        let other = if left_none { right } else { left };
                        if matches!(&other.ty, Ty::Optional(_)) {
                            let (val, ty) = self.lower_hir_contract_expr(other, ops)?;
                            let res = self.fresh_val();
                            ops.push(MlirOp::AvocetGeneric {
                                op_name: "avocet.none_eq".into(),
                                result: Some((res.clone(), MlirType::I1)),
                                operands: vec![(val, ty.clone())],
                                attrs: vec![
                                    ("two_word".into(), MlirAttr::Bool(ty == MlirType::I128)),
                                    ("negate".into(), MlirAttr::Bool(*op == BinaryOp::Ne)),
                                ],
                            });
                            return Some((res, MlirType::I1));
                        }
                    }
                }
                let (mut lv, mut lty) = self.lower_hir_contract_expr(left, ops)?;
                let outer_guard = self.contract_guard.clone();
                if matches!(op, BinaryOp::And | BinaryOp::Or)
                    && lty == MlirType::I1
                    && contract_int_op_may_trap(right)
                {
                    self.contract_guard =
                        Some(self.contract_right_guard(*op, &lv, outer_guard.clone(), ops));
                }
                let lowered_right = self.lower_hir_contract_expr(right, ops);
                self.contract_guard = outer_guard;
                let (mut rv, mut rty) = lowered_right?;
                if self.native_release
                    && *op == BinaryOp::Add
                    && lty == MlirType::AvocetStr
                    && rty == MlirType::AvocetStr
                {
                    let result = self.lower_binop(*op, (lv, lty), (rv, rty), [None; 2], ops);
                    self.contract_strings.push(result.0.clone());
                    return Some(result);
                }
                if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                    && !avocet_hir::has_primitive_equality(&left.ty)
                {
                    // DESIGN-FE-003: the same generated equality function the body calls.
                    let callee = avocet_mir::value_eq_glue::eq_function_name(&left.ty);
                    if !matches!(self.fn_ret_tys.get(&callee), Some(Some(MlirType::I1))) {
                        return None;
                    }
                    let equal = self.fresh_val();
                    ops.push(MlirOp::FuncCall {
                        result: Some((equal.clone(), MlirType::I1)),
                        callee,
                        args: vec![(lv, lty), (rv, rty)],
                    });
                    if *op == BinaryOp::Eq {
                        return Some((equal, MlirType::I1));
                    }
                    let truth = self.fresh_val();
                    ops.push(MlirOp::ConstBool {
                        result: truth.clone(),
                        value: true,
                    });
                    let res = self.fresh_val();
                    ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: ArithIntBinOp::XorI,
                        lhs: equal,
                        rhs: truth,
                        ty: MlirType::I1,
                    });
                    return Some((res, MlirType::I1));
                }
                // WASM reads a narrow integer in its own width; `Id<T>` and `Id<T>?` are the
                // two words of an `i128`, which only `==`/`!=` compare.
                let scalar = |ty: &MlirType| {
                    matches!(
                        ty,
                        MlirType::I1
                            | MlirType::I8
                            | MlirType::I16
                            | MlirType::I32
                            | MlirType::I64
                            | MlirType::F32
                            | MlirType::F64
                    )
                };
                let narrow =
                    |ty: &MlirType| matches!(ty, MlirType::I8 | MlirType::I16 | MlirType::I32);
                let comparison = matches!(
                    op,
                    BinaryOp::Eq
                        | BinaryOp::Ne
                        | BinaryOp::Lt
                        | BinaryOp::Le
                        | BinaryOp::Gt
                        | BinaryOp::Ge
                );
                // A literal is an `i64`: compare it with a narrow integer in that width.
                if comparison && narrow(&lty) && rty == MlirType::I64 {
                    lv = self.coerce_int(lv, &lty, &rty, int_signed(&left.ty), ops);
                    lty = MlirType::I64;
                } else if comparison && narrow(&rty) && lty == MlirType::I64 {
                    rv = self.coerce_int(rv, &rty, &lty, int_signed(&right.ty), ops);
                    rty = MlirType::I64;
                }
                let supported = match op {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => {
                        lty == rty && matches!(lty, MlirType::I64 | MlirType::F32 | MlirType::F64)
                    }
                    BinaryOp::Mod => lty == MlirType::I64 && rty == MlirType::I64,
                    BinaryOp::Eq | BinaryOp::Ne if lty == MlirType::I128 => lty == rty,
                    BinaryOp::Eq
                    | BinaryOp::Ne
                    | BinaryOp::Lt
                    | BinaryOp::Le
                    | BinaryOp::Gt
                    | BinaryOp::Ge => lty == rty && (scalar(&lty) || lty == MlirType::AvocetStr),
                    BinaryOp::And | BinaryOp::Or => lty == MlirType::I1 && rty == MlirType::I1,
                    _ => false,
                };
                if !supported {
                    return None;
                }
                if lty == MlirType::I64
                    && matches!(
                        op,
                        BinaryOp::Add
                            | BinaryOp::Sub
                            | BinaryOp::Mul
                            | BinaryOp::Div
                            | BinaryOp::Mod
                    )
                {
                    (lv, rv) = self.guard_contract_int_operands(*op, lv, rv, ops);
                }
                let result = self.lower_binop(
                    *op,
                    (lv, lty),
                    (rv, rty),
                    [int_signed(&left.ty), int_signed(&right.ty)],
                    ops,
                );
                if (self.native_release || self.wasm)
                    && matches!(
                        op,
                        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div
                    )
                    && let Some((min, max)) = expr.ty.narrow_int_range()
                {
                    self.int_range_assert(&result.0, min, CmpIPred::Sge, &expr.ty, ops);
                    self.int_range_assert(&result.0, max, CmpIPred::Sle, &expr.ty, ops);
                }
                Some(result)
            }
            _ => None,
        }
    }

    /// The `i1` under which the right operand of a contract's `and`/`or` is evaluated: the
    /// left operand allows it, and so does the guard of the enclosing operand.
    fn contract_right_guard(
        &mut self,
        op: BinaryOp,
        left: &MlirValue,
        outer: Option<MlirValue>,
        ops: &mut Vec<MlirOp>,
    ) -> MlirValue {
        let mut guard = left.clone();
        if op == BinaryOp::Or {
            guard = self.contract_not(&guard, ops);
        }
        let Some(outer) = outer else {
            return guard;
        };
        let res = self.fresh_val();
        ops.push(MlirOp::ArithIntBin {
            result: res.clone(),
            op: ArithIntBinOp::AndI,
            lhs: outer,
            rhs: guard,
            ty: MlirType::I1,
        });
        res
    }

    fn contract_not(&mut self, value: &MlirValue, ops: &mut Vec<MlirOp>) -> MlirValue {
        let truth = self.fresh_val();
        ops.push(MlirOp::ConstBool {
            result: truth.clone(),
            value: true,
        });
        let res = self.fresh_val();
        ops.push(MlirOp::ArithIntBin {
            result: res.clone(),
            op: ArithIntBinOp::XorI,
            lhs: value.clone(),
            rhs: truth,
            ty: MlirType::I1,
        });
        res
    }

    /// The `i64` operands of an integer operation in a contract, for a check that must not
    /// trap where `and`/`or` skips it. Both operands of `and`/`or` are lowered in line, which
    /// is unobservable but for these traps, so a skipped operation computes `0 op 0`, or
    /// `0 / 1` for `/` and `%`. Outside a right operand the values are unchanged.
    fn guard_contract_int_operands(
        &mut self,
        op: BinaryOp,
        lhs: MlirValue,
        rhs: MlirValue,
        ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirValue) {
        let Some(guard) = self.contract_guard.clone() else {
            return (lhs, rhs);
        };
        let word = |this: &mut Self, bit: MlirValue, ops: &mut Vec<MlirOp>| {
            this.coerce_int(bit, &MlirType::I1, &MlirType::I64, Some(false), ops)
        };
        let binary = |this: &mut Self, op, lhs, rhs, ops: &mut Vec<MlirOp>| {
            let result = this.fresh_val();
            ops.push(MlirOp::ArithIntBin {
                result: result.clone(),
                op,
                lhs,
                rhs,
                ty: MlirType::I64,
            });
            result
        };
        // All ones where the operation is evaluated, zero where it is skipped.
        let zero = self.fresh_val();
        ops.push(MlirOp::ConstInt {
            result: zero.clone(),
            value: 0,
            ty: MlirType::I64,
        });
        let evaluated = word(self, guard.clone(), ops);
        let mask = binary(self, ArithIntBinOp::SubI, zero, evaluated, ops);
        let lhs = binary(self, ArithIntBinOp::AndI, lhs, mask.clone(), ops);
        let mut rhs = binary(self, ArithIntBinOp::AndI, rhs, mask, ops);
        if matches!(op, BinaryOp::Div | BinaryOp::Mod) {
            let skipped = self.contract_not(&guard, ops);
            let skipped = word(self, skipped, ops);
            rhs = binary(self, ArithIntBinOp::OrI, rhs, skipped, ops);
        }
        (lhs, rhs)
    }

    /// Field `index` of the record whose invariant is being lowered, read as
    /// [`Self::lower_place_read`] reads a field.
    fn invariant_field(
        &mut self,
        index: usize,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        let (record_v, record_ty) = self.invariant_record.clone()?;
        let Ty::Named { name, .. } = &record_ty else {
            return None;
        };
        let field = self.struct_fields.get(name)?.get(index)?.0.clone();
        let field_avo = self.field_avo_ty(&record_ty, &field)?;
        let offset = self.field_offset(&record_ty, &field)?;
        let field_ty = ty_to_mlir(&field_avo);
        let res = self.fresh_val();
        if self.zero_sized(&field_avo) {
            ops.push(MlirOp::ConstInt {
                result: res.clone(),
                value: 0,
                ty: field_ty.clone(),
            });
            return Some((res, field_ty));
        }
        ops.push(MlirOp::AvocetGeneric {
            op_name: "avocet.field_get".to_string(),
            result: Some((res.clone(), field_ty.clone())),
            operands: vec![(record_v, MlirType::AvocetObj)],
            attrs: vec![
                ("offset".to_string(), MlirAttr::Int(offset as i64)),
                ("field".to_string(), MlirAttr::Str(field)),
            ],
        });
        if matches!(field_ty, MlirType::I8 | MlirType::I16 | MlirType::I32)
            && let Some(signed) = int_signed(&field_avo)
        {
            let wide = self.coerce_int(res, &field_ty, &MlirType::I64, Some(signed), ops);
            return Some((wide, MlirType::I64));
        }
        Some((res, field_ty))
    }

    /// The condition of the struct `invariant` of `struct_name` written `text`, over the
    /// record `record` of type `record_ty` (Week 97), or `None` when it has no lowering here.
    fn lower_invariant(
        &mut self,
        struct_name: &str,
        text: &str,
        (record, record_ty): (MlirValue, Ty),
        ops: &mut Vec<MlirOp>,
    ) -> Option<MlirValue> {
        // A generic struct's record is an instance such as `Checked<str>`, which MIR names
        // either way.
        let Ty::Named { name, .. } = &record_ty else {
            return None;
        };
        let base = name.split_once('<').map_or(name.as_str(), |(base, _)| base);
        if base
            != struct_name
                .split_once('<')
                .map_or(struct_name, |(base, _)| base)
        {
            return None;
        }
        let def = self
            .value_layouts
            .struct_def(name)
            .or_else(|| self.value_layouts.struct_def(base))?;
        let condition = def
            .invariants
            .iter()
            .find(|inv| {
                let raw = inv.raw_text.trim();
                raw.strip_prefix("invariant").unwrap_or(raw).trim() == text.trim()
            })?
            .condition
            .clone();
        self.invariant_record = Some((record, record_ty));
        let value = self.lower_hir_condition(&condition, ops);
        self.invariant_record = None;
        value
    }

    /// The place a contract operand names: a parameter, `result`, or a field path from one.
    fn hir_contract_place(&self, expr: &HirExpr) -> Option<MirPlace> {
        match &expr.kind {
            HirExprKind::Local(id) => {
                let key = SlotKey::Local(id.0);
                (self.slotted.contains_key(&key) || self.direct_ssa.contains_key(&key)).then(|| {
                    MirPlace::Local {
                        id: *id,
                        name: String::new(),
                    }
                })
            }
            HirExprKind::ResultRef if !self.capturing_old => {
                self.return_ty.is_some().then_some(MirPlace::ReturnSlot)
            }
            HirExprKind::Old { .. } if !self.capturing_old => {
                self.old_slots.get(&expr.span).cloned()
            }
            HirExprKind::Field { base, field, .. } => Some(MirPlace::Field {
                base: Box::new(self.hir_contract_place(base)?),
                field: field.clone(),
            }),
            _ => None,
        }
    }

    fn try_lower_simple_contract_atom(
        &mut self,
        atom: &str,
        ops: &mut Vec<MlirOp>,
    ) -> Option<(MlirValue, MlirType)> {
        // Integer literal
        if let Ok(v) = atom.replace('_', "").parse::<i64>() {
            let res = self.fresh_val();
            ops.push(MlirOp::ConstInt {
                result: res.clone(),
                value: v,
                ty: MlirType::I64,
            });
            return Some((res, MlirType::I64));
        }
        // `var.len`
        if let Some(base_name) = atom.strip_suffix(".len")
            && let Some(&lid) = self.name_to_local.get(base_name)
        {
            let (base_v, base_ty) = self.read_slot_key(SlotKey::Local(lid), ops);
            let res = self.fresh_val();
            if matches!(self.avo_tys.get(&SlotKey::Local(lid)), Some(Ty::Map { .. })) {
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.map_len".to_string(),
                    result: Some((res.clone(), MlirType::I64)),
                    operands: vec![(base_v, base_ty)],
                    attrs: vec![],
                });
            } else {
                ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.len".to_string(),
                    result: Some((res.clone(), MlirType::I64)),
                    operands: vec![(base_v, base_ty)],
                    attrs: vec![("base".to_string(), MlirAttr::Str(base_name.to_string()))],
                });
            }
            return Some((res, MlirType::I64));
        }
        // `result`
        if atom == "result" && self.return_ty.is_some() {
            return Some(self.read_slot_key(SlotKey::ReturnSlot, ops));
        }
        // Local variable / parameter
        if let Some(&lid) = self.name_to_local.get(atom) {
            return Some(self.read_slot_key(SlotKey::Local(lid), ops));
        }
        None
    }
    /// Lowers a `std.par.*` lambda (`|x, y| alpha * x + y`) into a self-contained
    /// [`ParKernelRegion`] whose captured outer variables are loaded in `outer_ops`.
    fn lower_par_kernel_lambda(
        &mut self,
        lparams: &[HirLambdaParam],
        lbody: &MirExpr,
        span: ByteSpan,
        outer_ops: &mut Vec<MlirOp>,
    ) -> ParKernelRegion {
        let mut param_map: HashMap<usize, (MlirValue, MlirType)> = HashMap::new();
        let mut params = Vec::with_capacity(lparams.len());
        for lp in lparams {
            let mty = ty_to_mlir(&lp.ty);
            let pname = self.fresh_val();
            let pval = MlirValue(format!("{}_{}", lp.name, pname.0));
            param_map.insert(lp.local_id.0, (pval.clone(), mty.clone()));
            params.push((pval, mty));
        }

        self.par_unsupported.clear();
        let mut body_ops = Vec::new();
        let mut captures = Vec::new();
        let mut captured_map: HashMap<usize, (MlirValue, MlirType)> = HashMap::new();
        let (yield_v, yield_ty) = self.lower_par_kernel_expr(
            lbody,
            &param_map,
            &mut captured_map,
            &mut captures,
            outer_ops,
            &mut body_ops,
        );

        let (capture_locals, captures) = captures.into_iter().unzip();
        ParKernelRegion {
            site: Some(span),
            capture_locals,
            params,
            captures,
            body_ops,
            yield_val: Some((yield_v, yield_ty)),
            unsupported: std::mem::take(&mut self.par_unsupported),
        }
    }

    fn lower_par_kernel_expr(
        &mut self,
        expr: &MirExpr,
        param_map: &HashMap<usize, (MlirValue, MlirType)>,
        captured_map: &mut HashMap<usize, (MlirValue, MlirType)>,
        captures: &mut Vec<(usize, (MlirValue, MlirType))>,
        outer_ops: &mut Vec<MlirOp>,
        body_ops: &mut Vec<MlirOp>,
    ) -> (MlirValue, MlirType) {
        let mty = ty_to_mlir(&expr.ty);
        match &expr.kind {
            MirExprKind::Local(lid) => {
                if let Some((v, t)) = param_map.get(&lid.0) {
                    return (v.clone(), t.clone());
                }
                if let Some((v, t)) = captured_map.get(&lid.0) {
                    return (v.clone(), t.clone());
                }
                let (v, t) = self.read_slot_key(SlotKey::Local(lid.0), outer_ops);
                captured_map.insert(lid.0, (v.clone(), t.clone()));
                captures.push((lid.0, (v.clone(), t.clone())));
                (v, t)
            }
            MirExprKind::IntLit(raw) => {
                let v = literal_word(raw);
                let res = self.fresh_val();
                let ty = if matches!(mty, MlirType::F32 | MlirType::F64) {
                    body_ops.push(MlirOp::ConstFloat {
                        result: res.clone(),
                        raw: format!("{v}.0"),
                        ty: mty.clone(),
                    });
                    mty
                } else {
                    body_ops.push(MlirOp::ConstInt {
                        result: res.clone(),
                        value: v,
                        ty: mty.clone(),
                    });
                    mty
                };
                (res, ty)
            }
            MirExprKind::FloatLit(raw) => {
                let res = self.fresh_val();
                let ty = if matches!(mty, MlirType::F32 | MlirType::F64) {
                    mty
                } else {
                    MlirType::F64
                };
                body_ops.push(MlirOp::ConstFloat {
                    result: res.clone(),
                    raw: raw.clone(),
                    ty: ty.clone(),
                });
                (res, ty)
            }
            MirExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => {
                let (ov, oty) = self.lower_par_kernel_expr(
                    operand,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let zero = self.fresh_val();
                let res = self.fresh_val();
                if matches!(oty, MlirType::F32 | MlirType::F64) {
                    body_ops.push(MlirOp::ConstFloat {
                        result: zero.clone(),
                        raw: "0.0".to_string(),
                        ty: oty.clone(),
                    });
                    body_ops.push(MlirOp::ArithFloatBin {
                        result: res.clone(),
                        op: ArithFloatBinOp::SubF,
                        lhs: zero,
                        rhs: ov,
                        ty: oty.clone(),
                    });
                } else {
                    body_ops.push(MlirOp::ConstInt {
                        result: zero.clone(),
                        value: 0,
                        ty: oty.clone(),
                    });
                    body_ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: ArithIntBinOp::SubI,
                        lhs: zero,
                        rhs: ov,
                        ty: oty.clone(),
                    });
                }
                (res, oty)
            }
            MirExprKind::Binary {
                op, left, right, ..
            } => {
                let (lv, lty) = self.lower_par_kernel_expr(
                    left,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let (rv, rty) = self.lower_par_kernel_expr(
                    right,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let res = self.fresh_val();
                if lty != rty {
                    self.par_unsupported.push("mixed scalar operands".into());
                }
                let cmp = match op {
                    BinaryOp::Eq => Some((CmpIPred::Eq, CmpFPred::Oeq)),
                    BinaryOp::Ne => Some((CmpIPred::Ne, CmpFPred::Une)),
                    BinaryOp::Lt => Some((CmpIPred::Slt, CmpFPred::Olt)),
                    BinaryOp::Le => Some((CmpIPred::Sle, CmpFPred::Ole)),
                    BinaryOp::Gt => Some((CmpIPred::Sgt, CmpFPred::Ogt)),
                    BinaryOp::Ge => Some((CmpIPred::Sge, CmpFPred::Oge)),
                    _ => None,
                };
                if let Some((int, float)) = cmp {
                    body_ops.push(if matches!(lty, MlirType::F32 | MlirType::F64) {
                        MlirOp::CmpF {
                            result: res.clone(),
                            pred: float,
                            lhs: lv,
                            rhs: rv,
                            ty: lty,
                        }
                    } else {
                        MlirOp::CmpI {
                            result: res.clone(),
                            pred: int,
                            lhs: lv,
                            rhs: rv,
                            ty: lty,
                        }
                    });
                    return (res, MlirType::I1);
                }
                let ty = if matches!(lty, MlirType::F32 | MlirType::F64) {
                    let fop = match op {
                        BinaryOp::Add => ArithFloatBinOp::AddF,
                        BinaryOp::Sub => ArithFloatBinOp::SubF,
                        BinaryOp::Mul => ArithFloatBinOp::MulF,
                        BinaryOp::Div => ArithFloatBinOp::DivF,
                        _ => {
                            self.par_unsupported
                                .push(format!("float operator '{op:?}'"));
                            ArithFloatBinOp::AddF
                        }
                    };
                    body_ops.push(MlirOp::ArithFloatBin {
                        result: res.clone(),
                        op: fop,
                        lhs: lv,
                        rhs: rv,
                        ty: lty.clone(),
                    });
                    lty
                } else {
                    let iop = match op {
                        BinaryOp::Add => ArithIntBinOp::AddI,
                        BinaryOp::Sub => ArithIntBinOp::SubI,
                        BinaryOp::Mul => ArithIntBinOp::MulI,
                        BinaryOp::Div => ArithIntBinOp::DivSI,
                        BinaryOp::Mod => ArithIntBinOp::RemSI,
                        _ => {
                            self.par_unsupported
                                .push(format!("integer operator '{op:?}'"));
                            ArithIntBinOp::AddI
                        }
                    };
                    body_ops.push(MlirOp::ArithIntBin {
                        result: res.clone(),
                        op: iop,
                        lhs: lv,
                        rhs: rv,
                        ty: lty.clone(),
                    });
                    lty
                };
                (res, ty)
            }
            MirExprKind::Call {
                callee: MirCallee::BuiltinFloatUnary(op, receiver),
                args,
            } if args.is_empty() => {
                let (value, ty) = self.lower_par_kernel_expr(
                    receiver,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let result = self.fresh_val();
                body_ops.push(MlirOp::AvocetGeneric {
                    op_name: format!("avocet.float_{}", op.name()),
                    result: Some((result.clone(), ty.clone())),
                    operands: vec![(value, ty.clone())],
                    attrs: Vec::new(),
                });
                (result, ty)
            }
            MirExprKind::Call {
                callee: MirCallee::BuiltinCast(target_ty),
                args,
            } if args.len() == 1 => {
                let target_mlir = ty_to_mlir(target_ty);
                if matches!(target_mlir, MlirType::F32 | MlirType::F64)
                    && let MirExprKind::FloatLit(raw) = &args[0].expr.kind
                {
                    let res = self.fresh_val();
                    body_ops.push(MlirOp::ConstFloat {
                        result: res.clone(),
                        raw: raw.clone(),
                        ty: target_mlir.clone(),
                    });
                    return (res, target_mlir);
                }
                let (v, vty) = self.lower_par_kernel_expr(
                    &args[0].expr,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let op = match (&vty, &target_mlir) {
                    (MlirType::F32, MlirType::F64) => "arith.extf",
                    (MlirType::F64, MlirType::F32) => "arith.truncf",
                    (MlirType::I32, MlirType::I64) => "arith.extsi",
                    (MlirType::I32 | MlirType::I64, MlirType::F32 | MlirType::F64)
                        if matches!(args[0].expr.ty, Ty::I32 | Ty::I64) =>
                    {
                        "arith.sitofp"
                    }
                    (from, to) if from == to && args[0].expr.ty == *target_ty => return (v, vty),
                    _ => {
                        self.par_unsupported
                            .push(format!("numeric cast from '{vty}' to '{target_mlir}'"));
                        return (v, vty);
                    }
                };
                let res = self.fresh_val();
                body_ops.push(MlirOp::AvocetGeneric {
                    op_name: op.into(),
                    result: Some((res.clone(), target_mlir.clone())),
                    operands: vec![(v, vty)],
                    attrs: Vec::new(),
                });
                (res, target_mlir)
            }
            MirExprKind::If {
                condition,
                then_branch,
                else_branch: Some(else_branch),
            } if then_branch.stmts.is_empty()
                && then_branch
                    .tail_expr
                    .as_deref()
                    .is_some_and(can_speculate_kernel_expr)
                && can_speculate_kernel_expr(else_branch) =>
            {
                let (cond, cond_ty) = self.lower_par_kernel_expr(
                    condition,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let (yes, yes_ty) = self.lower_par_kernel_expr(
                    then_branch.tail_expr.as_deref().unwrap(),
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                let (no, no_ty) = self.lower_par_kernel_expr(
                    else_branch,
                    param_map,
                    captured_map,
                    captures,
                    outer_ops,
                    body_ops,
                );
                if cond_ty != MlirType::I1 || yes_ty != no_ty {
                    self.par_unsupported
                        .push("incompatible scalar select operands".into());
                }
                let res = self.fresh_val();
                body_ops.push(MlirOp::AvocetGeneric {
                    op_name: "arith.select".into(),
                    result: Some((res.clone(), yes_ty.clone())),
                    operands: vec![(cond, cond_ty), (yes, yes_ty.clone()), (no, no_ty)],
                    attrs: Vec::new(),
                });
                (res, yes_ty)
            }
            MirExprKind::Block(blk) => {
                if !blk.stmts.is_empty() {
                    self.par_unsupported
                        .push("statements in a kernel block".to_string());
                    let z = self.emit_default_value(&mty, body_ops);
                    return (z, mty);
                }
                if let Some(tail) = &blk.tail_expr {
                    self.lower_par_kernel_expr(
                        tail,
                        param_map,
                        captured_map,
                        captures,
                        outer_ops,
                        body_ops,
                    )
                } else {
                    let z = self.emit_default_value(&mty, body_ops);
                    (z, mty)
                }
            }
            _ => {
                self.par_unsupported
                    .push(kernel_expr_kind(&expr.kind).to_string());
                let z = self.emit_default_value(&mty, body_ops);
                (z, mty)
            }
        }
    }
}

fn can_speculate_kernel_expr(expr: &MirExpr) -> bool {
    match &expr.kind {
        MirExprKind::Local(_) | MirExprKind::IntLit(_) | MirExprKind::FloatLit(_) => true,
        MirExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } => can_speculate_kernel_expr(operand),
        MirExprKind::Binary {
            op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
            left,
            right,
            ..
        } => can_speculate_kernel_expr(left) && can_speculate_kernel_expr(right),
        MirExprKind::Call {
            callee: MirCallee::BuiltinCast(_),
            args,
        } if args.len() == 1 => can_speculate_kernel_expr(&args[0].expr),
        MirExprKind::Block(block) if block.stmts.is_empty() => block
            .tail_expr
            .as_deref()
            .is_some_and(can_speculate_kernel_expr),
        _ => false,
    }
}

fn collect_par_lambdas_in_block(
    block: &MirBlock,
    out: &mut HashMap<ByteSpan, (Vec<HirLambdaParam>, MirExpr)>,
) {
    for stmt in &block.stmts {
        match stmt {
            MirStmt::Let { value, .. }
            | MirStmt::Assign { value, .. }
            | MirStmt::Defer { body: value, .. }
            | MirStmt::Expr(value) => collect_par_lambdas_in_expr(value, out),
            MirStmt::Return { value: Some(v), .. } => collect_par_lambdas_in_expr(v, out),
            MirStmt::Assert {
                condition, message, ..
            } => {
                collect_par_lambdas_in_expr(condition, out);
                if let Some(m) = message {
                    collect_par_lambdas_in_expr(m, out);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                collect_par_lambdas_in_expr(condition, out);
                collect_par_lambdas_in_block(body, out);
            }
            MirStmt::For { plan, body, .. } => {
                plan.visit_exprs(|expr| collect_par_lambdas_in_expr(expr, out));
                collect_par_lambdas_in_block(body, out);
            }
            MirStmt::Const(_) | MirStmt::Return { value: None, .. } => {}
        }
    }
    if let Some(tail) = &block.tail_expr {
        collect_par_lambdas_in_expr(tail, out);
    }
}

fn collect_par_lambdas_in_expr(
    expr: &MirExpr,
    out: &mut HashMap<ByteSpan, (Vec<HirLambdaParam>, MirExpr)>,
) {
    match &expr.kind {
        MirExprKind::Call { callee, args } => {
            for a in args {
                collect_par_lambdas_in_expr(&a.expr, out);
            }
            if let MirCallee::ImportedFunction { module, name } = callee
                && module == "std.par"
                && matches!(name.as_str(), "map" | "zip_map" | "reduce")
            {
                let lambda_idx = if name == "map" { 1 } else { 2 };
                if let Some(arg) = args.get(lambda_idx)
                    && let MirExprKind::Lambda { params, body } = &arg.expr.kind
                {
                    out.insert(expr.span, (params.clone(), body.as_ref().clone()));
                }
            }
            if let MirCallee::Method { receiver, .. }
            | MirCallee::BuiltinFloatUnary(_, receiver)
            | MirCallee::BuiltinFloatMinMax { receiver, .. } = callee
            {
                collect_par_lambdas_in_expr(receiver, out);
            } else if let MirCallee::Dynamic(inner) = callee {
                collect_par_lambdas_in_expr(inner, out);
            }
        }
        MirExprKind::Unary { operand, .. } | MirExprKind::Try(operand) => {
            collect_par_lambdas_in_expr(operand, out);
        }
        MirExprKind::Binary { left, right, .. } => {
            collect_par_lambdas_in_expr(left, out);
            collect_par_lambdas_in_expr(right, out);
        }
        MirExprKind::Field { base, .. } => collect_par_lambdas_in_expr(base, out),
        MirExprKind::Index { base, index } => {
            collect_par_lambdas_in_expr(base, out);
            collect_par_lambdas_in_expr(index, out);
        }
        MirExprKind::Block(blk) | MirExprKind::AsyncBlock(blk) => {
            collect_par_lambdas_in_block(blk, out);
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            collect_par_lambdas_in_expr(condition, out);
            collect_par_lambdas_in_block(then_branch, out);
            if let Some(eb) = else_branch {
                collect_par_lambdas_in_expr(eb, out);
            }
        }
        MirExprKind::ListLit(xs) | MirExprKind::TupleLit(xs) => {
            for x in xs {
                collect_par_lambdas_in_expr(x, out);
            }
        }
        MirExprKind::Match { scrutinee, arms } => {
            collect_par_lambdas_in_expr(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_par_lambdas_in_expr(g, out);
                }
                collect_par_lambdas_in_expr(&arm.body, out);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            for f in fields {
                collect_par_lambdas_in_expr(&f.value, out);
            }
        }
        MirExprKind::MapLit(entries) => {
            for entry in entries {
                collect_par_lambdas_in_expr(&entry.key, out);
                collect_par_lambdas_in_expr(&entry.value, out);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for part in parts {
                if let avocet_mir::MirStringPart::Expr { expr, .. } = part {
                    collect_par_lambdas_in_expr(expr, out);
                }
            }
        }
        MirExprKind::Lambda { body, .. } => collect_par_lambdas_in_expr(body, out),
        _ => {}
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
    contracts: &[HirContract],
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
    lowerer.contracts = contracts
        .iter()
        .map(|contract| (contract.span, contract.condition.clone()))
        .collect();
    lowerer.foreign = foreign.clone();
    let mut old_exprs = HashMap::new();
    if native_release {
        for contract in contracts {
            if contract.kind == avocet_parser::ContractKind::Ensures {
                avocet_mir::visit_old_snapshots(&contract.condition, &mut |expr| {
                    if let HirExprKind::Old { inner, .. } = &expr.kind {
                        old_exprs.insert(expr.span, inner.as_ref());
                    }
                });
            }
        }
    }
    let mut captured_old = Vec::new();
    let mut captured_places = HashSet::new();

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
                    if matches!(rvalue, MirRvalue::OldSnapshot(_))
                        && let MirPlace::Temp(temp) = place
                        && let Some(inner) = old_exprs.get(span)
                        && lowerer.capture_old(inner, place, &mut ops)
                    {
                        lowerer.old_slots.insert(*span, place.clone());
                        if avocet_mir::needs_rc(&inner.ty) {
                            captured_old.push((place.clone(), &inner.ty));
                            captured_places.insert(*temp);
                        }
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
                    span,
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
                    let at_call = *kind == ContractCheckKind::Requires && operand.is_some();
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
                    } else if (wasm
                        || at_call
                        || native_release && !matches!(kind, ContractCheckKind::Invariant { .. }))
                        && let Some(operand) = operand
                    {
                        let (value, ty) = lowerer.lower_operand(operand, &mut ops);
                        lowerer.coerce_type(value, &ty, &MlirType::I1, &mut ops)
                    } else {
                        let typed = matches!(
                            kind,
                            ContractCheckKind::Requires | ContractCheckKind::Ensures
                        )
                        .then(|| {
                            lowerer
                                .contracts
                                .iter()
                                .find(|(at, _)| at == span)
                                .map(|(_, condition)| condition.clone())
                        })
                        .flatten();
                        lowerer.lower_contract_condition(condition, typed.as_ref(), &mut ops)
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
                    // The MIR placeholder has no visible use. Its captured value stays
                    // alive through the postconditions (and across async suspension).
                    if matches!(place, MirPlace::Temp(temp) if captured_places.contains(temp)) {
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

        if matches!(bb.terminator, MirTerminator::Return { .. }) {
            for (place, ty) in &captured_old {
                let (value, mty) = lowerer.lower_place_read(place, &mut ops);
                lowerer.emit_value_drop(value, mty, ty, &mut ops);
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

/// Lowers a Week 26 [`PromoteFnSpec`] into a private MLIR helper function in the `avocet` dialect.
fn lower_promote_fn_spec(layouts: &ValueLayouts<'_>, spec: &PromoteFnSpec) -> MlirFunc {
    let arg_ty = ty_to_mlir(&spec.target_ty);
    let obj = MlirValue("arg0".to_string());
    let mut ops = Vec::new();

    // Check `kind == 00` and transition `00 -> 01` atomically.
    let did_promote = MlirValue("0".to_string());
    ops.push(MlirOp::AvocetGeneric {
        op_name: "avocet.header_promote_00_to_01".to_string(),
        result: Some((did_promote.clone(), MlirType::I1)),
        operands: vec![(obj.clone(), arg_ty.clone())],
        attrs: vec![("ty".to_string(), MlirAttr::Str(spec.target_ty.to_string()))],
    });

    let mut child_ops = Vec::new();
    let mut next_id = 1usize;
    match &spec.kind {
        PromoteTypeKind::Struct { rc_fields, .. } => {
            for f in rc_fields {
                let child_val = MlirValue(format!("{next_id}"));
                next_id += 1;
                let child_ty = ty_to_mlir(&f.field_ty);
                let mut attrs = vec![("field".to_string(), MlirAttr::Str(f.field_name.clone()))];
                if let Ok(offset) = layouts.field_offset(&spec.target_ty, f.field_index) {
                    attrs.push(("offset".to_string(), MlirAttr::Int(offset as i64)));
                }
                child_ops.push(MlirOp::AvocetGeneric {
                    op_name: "avocet.field_get".to_string(),
                    result: Some((child_val.clone(), child_ty.clone())),
                    operands: vec![(obj.clone(), arg_ty.clone())],
                    attrs,
                });
                child_ops.push(MlirOp::AvocetPromoteAtomic {
                    value: child_val,
                    ty: child_ty,
                    promote_fn: f.child_promote_fn.clone(),
                });
            }
        }
        PromoteTypeKind::List {
            elem_promote_fn: Some(elem_fn),
            ..
        } => {
            child_ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.promote_list_elems".to_string(),
                result: None,
                operands: vec![(obj.clone(), arg_ty.clone())],
                attrs: vec![(
                    "elem_promote_fn".to_string(),
                    MlirAttr::Str(elem_fn.clone()),
                )],
            });
        }
        PromoteTypeKind::Optional {
            inner_promote_fn, ..
        } => {
            child_ops.push(MlirOp::AvocetGeneric {
                op_name: "avocet.promote_optional_payload".to_string(),
                result: None,
                operands: vec![(obj.clone(), arg_ty.clone())],
                attrs: vec![(
                    "inner_promote_fn".to_string(),
                    MlirAttr::Str(inner_promote_fn.clone()),
                )],
            });
        }
        _ => {}
    }

    let blocks = if child_ops.is_empty() {
        vec![MlirBlock {
            label: "bb0".to_string(),
            ops,
            terminator: MlirTerminator::Return { value: None },
        }]
    } else {
        vec![
            MlirBlock {
                label: "bb0".to_string(),
                ops,
                terminator: MlirTerminator::CondBr {
                    cond: did_promote,
                    then_target: "promote_children".to_string(),
                    else_target: "done".to_string(),
                },
            },
            MlirBlock {
                label: "promote_children".to_string(),
                ops: child_ops,
                terminator: MlirTerminator::Br {
                    target: "done".to_string(),
                },
            },
            MlirBlock {
                label: "done".to_string(),
                ops: Vec::new(),
                terminator: MlirTerminator::Return { value: None },
            },
        ]
    };

    MlirFunc {
        name: spec.fn_name.clone(),
        is_private: true,
        params: vec![MlirParam {
            value: obj,
            ty: arg_ty,
            attrs: vec![(
                "avocet.ownership".to_string(),
                MlirAttr::Str("borrowed".to_string()),
            )],
        }],
        return_ty: None,
        attrs: vec![("avocet.promote_helper".to_string(), MlirAttr::Bool(true))],
        blocks,
    }
}

/// Whether a contract condition contains integer arithmetic, whose checks can trap.
fn contract_int_op_may_trap(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Unary { op, operand } => {
            *op == UnaryOp::Neg && int_signed(&operand.ty).is_some()
                || contract_int_op_may_trap(operand)
        }
        HirExprKind::Binary { op, left, right } => {
            matches!(
                op,
                BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod
            ) && int_signed(&left.ty).is_some()
                || contract_int_op_may_trap(left)
                || contract_int_op_may_trap(right)
        }
        HirExprKind::Field { base, .. } => contract_int_op_may_trap(base),
        HirExprKind::Call {
            callee: avocet_hir::HirCallee::BuiltinCast(target),
            args,
        } => target.is_int() || args.iter().any(contract_int_op_may_trap),
        _ => false,
    }
}

/// Whether an integer type is signed (`None` for any other type).
fn int_signed(ty: &Ty) -> Option<bool> {
    match ty {
        Ty::I8 | Ty::I16 | Ty::I32 | Ty::I64 => Some(true),
        Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64 | Ty::Bool => Some(false),
        _ => None,
    }
}

fn int_width(ty: &Ty) -> u32 {
    match ty {
        Ty::I8 | Ty::U8 => 8,
        Ty::I16 | Ty::U16 => 16,
        Ty::I32 | Ty::U32 => 32,
        _ => 64,
    }
}

fn ensure_int_ty(ty: &MlirType) -> MlirType {
    match ty {
        MlirType::I1 | MlirType::I8 | MlirType::I16 | MlirType::I32 | MlirType::I64 => ty.clone(),
        _ => MlirType::I64,
    }
}

fn place_symbolic_name(place: &MirPlace) -> String {
    match place {
        MirPlace::Local { name, .. } => name.clone(),
        MirPlace::Temp(t) => format!("_t{}", t.0),
        MirPlace::ReturnSlot => "_ret".to_string(),
        MirPlace::Field { base, field } => format!("{}.{field}", place_symbolic_name(base)),
        MirPlace::Index { base, .. } => format!("{}[]", place_symbolic_name(base)),
    }
}

fn operand_symbolic_name(op: &MirOperand) -> Option<String> {
    match op {
        MirOperand::Place(p) => Some(place_symbolic_name(p)),
        MirOperand::ConstInt(raw) => Some(raw.chars().filter(|&c| c != '_').collect()),
        _ => None,
    }
}

fn place_root_slot(place: &MirPlace) -> Option<SlotKey> {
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
        MirRvalue::Lambda { .. } | MirRvalue::OldSnapshot(_) | MirRvalue::AsyncSpawn(_) => {}
    }
}

/// Short description of a kernel expression kind with no scalar MLIR lowering yet.
fn kernel_expr_kind(kind: &MirExprKind) -> &'static str {
    match kind {
        MirExprKind::If { .. } => "'if' expression",
        MirExprKind::Match { .. } => "'match' expression",
        MirExprKind::Call { .. } => "function call",
        MirExprKind::Field { .. } => "field access",
        MirExprKind::Index { .. } => "indexing",
        MirExprKind::BoolLit(_) => "bool literal",
        MirExprKind::Unary { .. } => "logical 'not'",
        MirExprKind::ConstRef { .. } => "constant reference",
        _ => "unsupported expression",
    }
}

/// The primitive comparison of a Map value type for `avocet.map_eq`, or `None` when its
/// values compare through their generated equality function.
fn map_value_kind(ty: &Ty) -> Option<&'static str> {
    if !avocet_hir::has_primitive_equality(ty) {
        return None;
    }
    Some(match ty {
        Ty::Bool | Ty::I8 | Ty::U8 => "i8",
        Ty::I16 | Ty::U16 => "i16",
        Ty::I32 | Ty::U32 => "i32",
        Ty::F32 => "f32",
        Ty::F64 => "f64",
        Ty::Str => "str",
        Ty::Unit => "unit",
        Ty::Named { name, .. } if name == "std.arena.Id" => "id",
        ty if is_two_word_id_optional(ty) => "id",
        _ => "i64",
    })
}

/// Whether an `Optional` is the two-word `Id<T>?`, whose `none` is the zero handle.
fn is_two_word_id_optional(ty: &Ty) -> bool {
    matches!(ty, Ty::Optional(inner)
        if matches!(inner.as_ref(), Ty::Named { name, .. } if name == "std.arena.Id"))
}

#[cfg(test)]
mod map_release_plan_tests {
    use super::*;

    #[test]
    fn planned_map_release_matches_existing_callback_encoding() {
        let layouts = ValueLayouts::new(&[]);
        let enums = EnumDefs::new();
        let planner = avocet_mir::MapValuePlanner::new(&layouts, enums.values());
        let cases = vec![
            Ty::Bool,
            Ty::F32,
            Ty::Str,
            Ty::List(Box::new(Ty::I64)),
            Ty::List(Box::new(Ty::Str)),
            Ty::List(Box::new(Ty::List(Box::new(Ty::Str)))),
            Ty::Tuple(vec![Ty::I64, Ty::Str]),
            Ty::Optional(Box::new(Ty::Str)),
            Ty::Optional(Box::new(Ty::Optional(Box::new(Ty::Named {
                name: "std.arena.Id".into(),
                args: vec![Ty::I64],
            })))),
            Ty::Result {
                ok: Box::new(Ty::Str),
                err: Box::new(Ty::I64),
            },
            Ty::Result {
                ok: Box::new(Ty::Named {
                    name: "std.arena.Id".into(),
                    args: vec![Ty::I64],
                }),
                err: Box::new(Ty::Str),
            },
            Ty::Map {
                key: Box::new(Ty::Str),
                value: Box::new(Ty::I64),
            },
        ];
        for ty in cases {
            let plan = planner.plan(&ty).unwrap();
            assert_eq!(
                encode_release_plan(&layouts, &plan),
                release_layout(&layouts, &enums, &ty),
                "{ty}"
            );
        }
        // ADR-0025 Q1: nested box lists and lists of Maps/Pools encode as `D(...)`.
        let nested_tuple_list = Ty::List(Box::new(Ty::List(Box::new(Ty::Tuple(vec![
            Ty::I64,
            Ty::Str,
        ])))));
        assert_eq!(
            release_layout(&layouts, &enums, &nested_tuple_list).as_deref(),
            Some("D(B(R#0(16;s@8)))")
        );
        let nested_opt_list = Ty::List(Box::new(Ty::List(Box::new(Ty::Optional(Box::new(
            Ty::I64,
        ))))));
        assert_eq!(
            release_layout(&layouts, &enums, &nested_opt_list).as_deref(),
            Some("D(B(O#0(w)))")
        );
        let map_list = Ty::List(Box::new(Ty::Map {
            key: Box::new(Ty::Str),
            value: Box::new(Ty::I64),
        }));
        assert_eq!(
            release_layout(&layouts, &enums, &map_list).as_deref(),
            Some("D(H)")
        );
        // ADR-0025 Q2: scoped capabilities are rejected inside boxes/containers.
        assert_eq!(
            release_layout(
                &layouts,
                &enums,
                &Ty::Optional(Box::new(Ty::Named {
                    name: "TaskHandle".into(),
                    args: vec![Ty::I64],
                })),
            ),
            None
        );
    }

    #[test]
    fn planned_runtime_handles_have_distinct_release_encodings() {
        let layouts = ValueLayouts::new(&[]);
        let enums = EnumDefs::new();
        let planner = avocet_mir::MapValuePlanner::new(&layouts, enums.values());
        for (name, code) in [
            (avocet_ffi::PY_OBJECT, "o"),
            (avocet_ffi::PY_ERROR, "e"),
            (avocet_hir::ty::TENSOR, "t"),
            ("std.db.Pool", "d"),
            ("std.net.Stream", "n"),
        ] {
            let ty = Ty::Named {
                name: name.into(),
                args: vec![],
            };
            let plan = planner.plan(&ty).unwrap();
            assert_eq!(encode_release_plan(&layouts, &plan).as_deref(), Some(code));
        }
    }

    #[test]
    fn recursive_enum_release_layouts_encode_cycles_and_preserve_list_recursion() {
        use avocet_hir::{
            EnumId, HirEnum, HirEnumVariant, HirEnumVariantKind, HirStruct, HirStructField,
            StructId,
        };

        let named = |name: &str, args: Vec<Ty>| Ty::Named {
            name: name.into(),
            args,
        };
        let field = |name: &str, ty: Ty| HirStructField {
            is_pub: true,
            name: name.into(),
            ty,
            default: None,
            span: ByteSpan::default(),
        };
        let unit_v = |name: &str| HirEnumVariant {
            name: name.into(),
            kind: HirEnumVariantKind::Unit,
            span: ByteSpan::default(),
        };
        let tuple_v = |name: &str, tys: Vec<Ty>| HirEnumVariant {
            name: name.into(),
            kind: HirEnumVariantKind::Tuple(tys),
            span: ByteSpan::default(),
        };

        let op_direct = named("OpDirect", vec![]);
        let op_struct = named("OpStruct", vec![]);
        let node_struct = named("NodeStruct", vec![]);
        let op_list = named("OpList", vec![]);
        let node_list = named("NodeList", vec![]);
        let expr_ty = named("Expr", vec![]);
        let term_ty = named("Term", vec![]);
        let opt_rec = named("OptRec", vec![]);
        let tup_rec = named("TupRec", vec![]);
        let map_rec = named("MapRec", vec![]);
        let ui_node_t = named("UiNode", vec![named("M", vec![])]);
        let chain_t = named("Chain", vec![named("T", vec![])]);
        let poly_t = named("Poly", vec![Ty::List(Box::new(named("T", vec![])))]);

        let structs = vec![
            HirStruct {
                id: StructId(0),
                is_pub: true,
                name: "NodeStruct".into(),
                generic_params: vec![],
                fields: vec![field("op", op_struct.clone()), field("id", Ty::I64)],
                invariants: vec![],
                span: ByteSpan::default(),
            },
            HirStruct {
                id: StructId(1),
                is_pub: true,
                name: "NodeList".into(),
                generic_params: vec![],
                fields: vec![field("op", op_list.clone()), field("id", Ty::I64)],
                invariants: vec![],
                span: ByteSpan::default(),
            },
        ];
        let enum_list = vec![
            HirEnum {
                id: EnumId(0),
                is_pub: true,
                name: "OpDirect".into(),
                generic_params: vec![],
                variants: vec![unit_v("Leaf"), tuple_v("Neg", vec![op_direct.clone()])],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(1),
                is_pub: true,
                name: "OpStruct".into(),
                generic_params: vec![],
                variants: vec![unit_v("Leaf"), tuple_v("Neg", vec![node_struct])],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(2),
                is_pub: true,
                name: "OpList".into(),
                generic_params: vec![],
                variants: vec![
                    unit_v("Leaf"),
                    tuple_v("Add", vec![Ty::List(Box::new(node_list))]),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(3),
                is_pub: true,
                name: "Expr".into(),
                generic_params: vec![],
                variants: vec![tuple_v("Lit", vec![Ty::I64]), tuple_v("Neg", vec![term_ty])],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(4),
                is_pub: true,
                name: "Term".into(),
                generic_params: vec![],
                variants: vec![unit_v("One"), tuple_v("Wrap", vec![expr_ty.clone()])],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(5),
                is_pub: true,
                name: "OptRec".into(),
                generic_params: vec![],
                variants: vec![
                    unit_v("Leaf"),
                    tuple_v("Next", vec![Ty::Optional(Box::new(opt_rec.clone()))]),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(6),
                is_pub: true,
                name: "TupRec".into(),
                generic_params: vec![],
                variants: vec![
                    unit_v("Leaf"),
                    tuple_v("Pair", vec![Ty::Tuple(vec![tup_rec.clone(), Ty::I64])]),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(7),
                is_pub: true,
                name: "MapRec".into(),
                generic_params: vec![],
                variants: vec![
                    unit_v("Leaf"),
                    tuple_v(
                        "Branch",
                        vec![Ty::Map {
                            key: Box::new(Ty::Str),
                            value: Box::new(map_rec.clone()),
                        }],
                    ),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(8),
                is_pub: true,
                name: "UiNode".into(),
                generic_params: vec!["M".into()],
                variants: vec![
                    tuple_v("Leaf", vec![named("M", vec![])]),
                    tuple_v("Column", vec![Ty::List(Box::new(ui_node_t))]),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(9),
                is_pub: true,
                name: "Chain".into(),
                generic_params: vec!["T".into()],
                variants: vec![
                    unit_v("Nil"),
                    tuple_v("Cons", vec![named("T", vec![]), chain_t]),
                ],
                span: ByteSpan::default(),
            },
            HirEnum {
                id: EnumId(10),
                is_pub: true,
                name: "Poly".into(),
                generic_params: vec!["T".into()],
                variants: vec![unit_v("Nil"), tuple_v("More", vec![poly_t])],
                span: ByteSpan::default(),
            },
        ];
        let layouts = ValueLayouts::new(&structs);
        let mut enums = EnumDefs::new();
        for def in enum_list {
            enums.insert(def.name.clone(), def);
        }

        assert_eq!(
            release_layout(&layouts, &enums, &op_direct).as_deref(),
            Some("E#0(8;|16;^0@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &op_struct).as_deref(),
            Some("E#0(8;|16;R#1(16;^0@0)@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &op_list).as_deref(),
            Some("E#0(8;|16;B(R#1(16;^0@0))@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &expr_ty).as_deref(),
            Some("E#0(16;|16;E#1(8;|16;^0@8)@8)")
        );
        // Existing list-recursive enum (`Column([UiNode<M>])`) keeps its `B(^0)` encoding.
        assert_eq!(
            release_layout(&layouts, &enums, &named("UiNode", vec![Ty::I64])).as_deref(),
            Some("E#0(16;|16;B(^0)@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &opt_rec).as_deref(),
            Some("E#0(8;|16;O#1(^0)@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &tup_rec).as_deref(),
            Some("E#0(8;|16;R#1(16;^0@0)@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &map_rec).as_deref(),
            Some("E#0(8;|16;H@8)")
        );
        assert_eq!(
            release_layout(&layouts, &enums, &named("Chain", vec![Ty::Str])).as_deref(),
            Some("E#0(8;|24;s@8,^0@16)")
        );
        // The planner recurses up to its depth limit, which needs more than the 2 MiB stack of a
        // test thread in a debug build.
        let poly = std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(16 * 1024 * 1024)
                .spawn_scoped(scope, || {
                    let layouts = ValueLayouts::new(&structs);
                    release_layout(&layouts, &enums, &named("Poly", vec![Ty::I64]))
                })
                .unwrap()
                .join()
                .unwrap()
        });
        assert_eq!(poly, None);
    }
}
