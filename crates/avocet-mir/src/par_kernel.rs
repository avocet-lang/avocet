//! Scalar kernel patterns, common MIR user-function expansion, and support validation shared by
//! `check` and the native backends (`std.par.map`, `std.par.zip_map`, `std.par.reduce`).

use std::collections::{BTreeSet, HashMap, HashSet};

use avocet_diag::ByteSpan;
use avocet_hir::const_eval::{ConstVal, eval_const_expr, eval_consts, parse_int_literal};
use avocet_hir::{
    BindingOrigin, FnId, HirBlock, HirCallee, HirExpr, HirExprKind, HirIterationSource,
    HirLambdaParam, HirPattern, HirPatternKind, HirProgram, HirStmt, HirStringPart, LocalId,
    LocalInfo, Ty,
};
use avocet_parser::{AssignOp, BinaryOp, UnaryOp};

use crate::ffi_safety::{visit_block_exprs, visit_block_stmts};
use crate::kernel_safety::kernel_arg_index;
use crate::{
    MirBlock, MirCallArg, MirCallee, MirExpr, MirExprKind, MirFn, MirIterationPlan,
    MirIterationSource, MirMapEntry, MirMatchArm, MirProgram, MirRange, MirStmt, MirStringPart,
    MirStructLitField,
};

/// Maximum AST budget when normalizing early `return`s and expanding user functions into a kernel.
const MAX_KERNEL_EXPAND_NODES: usize = 512;
/// Internal list method of [`run_as_loop`]: traps unless the other list has the same length.
pub(crate) const CHECK_EQUAL_LENGTHS: &str = "$check_equal_lengths";
/// Maximum transitive call nesting depth when expanding user functions into a kernel.
const MAX_KERNEL_CALL_DEPTH: usize = 16;

/// Types supported as scalar elements, captures, and results of native `std.par` kernels.
pub fn is_kernel_scalar(ty: &Ty) -> bool {
    ty.is_int() || ty.is_float() || *ty == Ty::Bool
}

/// Standard-library and runtime namespaces whose functions cannot execute inside a `std.par` kernel.
/// (`std.math.sqrt` is already lowered to `MirCallee::BuiltinFloatUnary` in HIR.)
pub fn is_host_std_module(module: &str) -> bool {
    module == "std"
        || module.starts_with("std.")
        || matches!(module, "task" | "ffi" | "value" | "py")
}

/// A self-contained, const-folded, return-normalized pure scalar function body that can be
/// expanded into a `std.par` kernel in the same module or an importing module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelFnTemplate {
    /// The type parameters of a generic function: the types below name them, and a call
    /// replaces them.
    pub generic_params: Vec<String>,
    pub params: Vec<LocalInfo>,
    pub extra_locals: Vec<LocalInfo>,
    pub body: MirExpr,
}

impl KernelFnTemplate {
    /// The type arguments of a call with these argument types and this result.
    fn type_args<'t>(&self, args: impl Iterator<Item = &'t Ty>, ret: &Ty) -> HashMap<String, Ty> {
        let mut subst = HashMap::new();
        let mut unify = |pattern: &Ty, ty: &Ty| {
            crate::monomorph::unify_param_ty(pattern, ty, &self.generic_params, &mut subst);
        };
        for (param, arg) in self.params.iter().zip(args) {
            unify(&param.ty, arg);
        }
        unify(&self.body.ty, ret);
        subst
    }

    /// Why a call with these types cannot run on the device: a type argument lives on the heap.
    /// `is_scalar` tells the types that do not.
    pub(crate) fn unsafe_type_arg<'t>(
        &self,
        args: impl Iterator<Item = &'t Ty>,
        ret: &Ty,
        is_scalar: impl Fn(&Ty) -> bool,
    ) -> Option<String> {
        let subst = self.type_args(args, ret);
        let mut params = self.generic_params.iter();
        params.find_map(|name| {
            let ty = subst.get(name).filter(|ty| !is_scalar(ty))?;
            Some(format!("type argument '{name}' is the heap type '{ty}'"))
        })
    }
}

/// Why a user function cannot be expanded into a `std.par` kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KernelFnRejection {
    /// Violates the `E5010` device-safety rules (non-scalar type, heap allocation, host call,
    /// recursion).
    Unsafe(String),
    /// Device-safe scalar code that an inline kernel cannot express, such as a loop. A launch
    /// that calls it runs as an ordinary loop on the CPU ([`run_as_loop`]).
    Loop(String),
    /// Code that no `std.par` kernel supports (`E4017`).
    Unsupported(String),
}

/// Exported kernel-expansion summary for `pub fn` items of dependency modules,
/// keyed by `(module_name, fn_name)`.
pub type ImportedKernelFns = HashMap<(String, String), Result<KernelFnTemplate, KernelFnRejection>>;

/// One unsupported construct inside a `std.par` kernel, reported as `E4017` by `check`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelSupportError {
    pub span: ByteSpan,
    pub what: String,
    pub label: String,
    /// Whether the launch can run as an ordinary loop instead ([`run_as_loop`]).
    pub as_loop: bool,
}

impl KernelSupportError {
    /// Why the function that contains the construct has no template.
    fn rejection(self) -> KernelFnRejection {
        if self.as_loop {
            KernelFnRejection::Loop(self.what)
        } else {
            KernelFnRejection::Unsupported(self.what)
        }
    }
}

/// Collects the scalar kernel's free local bindings in local-ID order.
pub fn captured_locals(params: &[HirLambdaParam], body: &MirExpr) -> BTreeSet<usize> {
    let mut defined = params.iter().map(|param| param.local_id).collect();
    let mut referenced = BTreeSet::new();
    crate::promote::collect_expr_local_uses(body, &mut defined, &mut referenced);
    referenced
}

fn expr_uses_local(expr: &MirExpr, id: LocalId) -> bool {
    let mut defined = HashSet::new();
    let mut referenced = BTreeSet::new();
    crate::promote::collect_expr_local_uses(expr, &mut defined, &mut referenced);
    referenced.contains(&id.0)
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

/// Returns true only when literal `lo`/`hi` expressions prove `lo <= hi` (and non-NaN for floats).
pub fn clamp_expr_bounds_proven_valid(ty: &Ty, lo: &MirExpr, hi: &MirExpr) -> bool {
    let lo = unwrap_tail_expr(lo);
    let hi = unwrap_tail_expr(hi);
    match ty {
        Ty::I8 | Ty::I16 | Ty::I32 | Ty::I64 => {
            let parse = |expr: &MirExpr| match &expr.kind {
                MirExprKind::IntLit(raw) => parse_int_literal(raw).ok(),
                MirExprKind::Unary {
                    op: UnaryOp::Neg,
                    operand,
                } => match &unwrap_tail_expr(operand).kind {
                    MirExprKind::IntLit(raw) => {
                        parse_int_literal(raw).ok().and_then(i64::checked_neg)
                    }
                    _ => None,
                },
                _ => None,
            };
            matches!((parse(lo), parse(hi)), (Some(lo), Some(hi)) if lo <= hi)
        }
        Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64 => {
            let parse = |expr: &MirExpr| match &expr.kind {
                MirExprKind::IntLit(raw) => raw.replace('_', "").parse::<u64>().ok(),
                _ => None,
            };
            matches!((parse(lo), parse(hi)), (Some(lo), Some(hi)) if lo <= hi)
        }
        Ty::F32 => {
            let parse = |expr: &MirExpr| match &expr.kind {
                MirExprKind::FloatLit(raw) => raw.replace('_', "").parse::<f32>().ok(),
                MirExprKind::Unary {
                    op: UnaryOp::Neg,
                    operand,
                } => match &unwrap_tail_expr(operand).kind {
                    MirExprKind::FloatLit(raw) => {
                        raw.replace('_', "").parse::<f32>().ok().map(|v| -v)
                    }
                    _ => None,
                },
                _ => None,
            };
            matches!(
                (parse(lo), parse(hi)),
                (Some(lo), Some(hi)) if !lo.is_nan() && !hi.is_nan() && lo <= hi
            )
        }
        Ty::F64 => {
            let parse = |expr: &MirExpr| match &expr.kind {
                MirExprKind::FloatLit(raw) => raw.replace('_', "").parse::<f64>().ok(),
                MirExprKind::Unary {
                    op: UnaryOp::Neg,
                    operand,
                } => match &unwrap_tail_expr(operand).kind {
                    MirExprKind::FloatLit(raw) => {
                        raw.replace('_', "").parse::<f64>().ok().map(|v| -v)
                    }
                    _ => None,
                },
                _ => None,
            };
            matches!(
                (parse(lo), parse(hi)),
                (Some(lo), Some(hi)) if !lo.is_nan() && !hi.is_nan() && lo <= hi
            )
        }
        _ => false,
    }
}

/// Matches `alpha * x + y` (or any commutative arrangement) returning `(alpha_expr, swapped)`.
pub fn match_scale_add_expr<'a>(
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

/// Matches `x <op> y` returning `0:add, 1:sub, 2:mul, 3:div`.
pub fn match_zip_binop_expr(body: &MirExpr, x_id: LocalId, y_id: LocalId) -> Option<i64> {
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
pub fn match_map_affine_expr(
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
pub fn match_reduce_add_expr(body: &MirExpr, acc_id: LocalId, x_id: LocalId) -> bool {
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

/// True for floating-point expressions whose evaluation cannot trap.
pub fn float_kernel_without_traps(expr: &MirExpr) -> bool {
    expr.ty.is_float() && scalar_expr_without_traps(expr)
}

fn scalar_block_without_traps(block: &MirBlock) -> bool {
    block.stmts.iter().all(scalar_stmt_without_traps)
        && block
            .tail_expr
            .as_deref()
            .is_some_and(scalar_expr_without_traps)
}

fn scalar_stmt_without_traps(stmt: &MirStmt) -> bool {
    match stmt {
        MirStmt::Let { value, .. } | MirStmt::Expr(value) => scalar_expr_without_traps(value),
        MirStmt::Const(_) => true,
        _ => false,
    }
}

fn scalar_expr_without_traps(expr: &MirExpr) -> bool {
    match &expr.kind {
        MirExprKind::Local(_)
        | MirExprKind::IntLit(_)
        | MirExprKind::FloatLit(_)
        | MirExprKind::BoolLit(_)
        | MirExprKind::ConstRef { .. } => is_kernel_scalar(&expr.ty),
        MirExprKind::Unary { op, operand } => match op {
            UnaryOp::Neg => operand.ty.is_float() && scalar_expr_without_traps(operand),
            UnaryOp::Not => operand.ty == Ty::Bool && scalar_expr_without_traps(operand),
            UnaryOp::BitNot => operand.ty.is_int() && scalar_expr_without_traps(operand),
            UnaryOp::Await => false,
        },
        MirExprKind::Binary {
            op, left, right, ..
        } => {
            if left.ty.is_float() {
                matches!(
                    op,
                    BinaryOp::Add
                        | BinaryOp::Sub
                        | BinaryOp::Mul
                        | BinaryOp::Div
                        | BinaryOp::Eq
                        | BinaryOp::Ne
                        | BinaryOp::Lt
                        | BinaryOp::Le
                        | BinaryOp::Gt
                        | BinaryOp::Ge
                ) && scalar_expr_without_traps(left)
                    && scalar_expr_without_traps(right)
            } else if left.ty == Ty::Bool {
                matches!(
                    op,
                    BinaryOp::And | BinaryOp::Or | BinaryOp::Eq | BinaryOp::Ne
                ) && scalar_expr_without_traps(left)
                    && scalar_expr_without_traps(right)
            } else if left.ty.is_int() {
                matches!(
                    op,
                    BinaryOp::BitAnd
                        | BinaryOp::BitOr
                        | BinaryOp::BitXor
                        | BinaryOp::Eq
                        | BinaryOp::Ne
                        | BinaryOp::Lt
                        | BinaryOp::Le
                        | BinaryOp::Gt
                        | BinaryOp::Ge
                ) && scalar_expr_without_traps(left)
                    && scalar_expr_without_traps(right)
            } else {
                false
            }
        }
        MirExprKind::Call { callee, args } => match callee {
            MirCallee::BuiltinFloatUnary(_, receiver) => {
                args.is_empty() && scalar_expr_without_traps(receiver)
            }
            MirCallee::BuiltinFloatMinMax { receiver, .. } => {
                args.len() == 1
                    && scalar_expr_without_traps(receiver)
                    && scalar_expr_without_traps(&args[0].expr)
            }
            MirCallee::Method {
                receiver, method, ..
            } if method == "$numeric_clamp" && args.len() == 2 => {
                clamp_expr_bounds_proven_valid(&expr.ty, &args[0].expr, &args[1].expr)
                    && scalar_expr_without_traps(receiver)
                    && scalar_expr_without_traps(&args[0].expr)
                    && scalar_expr_without_traps(&args[1].expr)
            }
            MirCallee::BuiltinCast(target) if target.is_float() && args.len() == 1 => {
                scalar_expr_without_traps(&args[0].expr)
            }
            _ => false,
        },
        MirExprKind::If {
            condition,
            then_branch,
            else_branch: Some(else_expr),
        } => {
            scalar_expr_without_traps(condition)
                && scalar_block_without_traps(then_branch)
                && scalar_expr_without_traps(else_expr)
        }
        MirExprKind::Block(block) => scalar_block_without_traps(block),
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Common MIR user-function expansion into `std.par` kernels
// ---------------------------------------------------------------------------------------------

/// Output of expanding user function calls inside `std.par` kernels of one module.
#[derive(Default)]
pub struct KernelExpansionResult {
    /// True if any function, method, or test body was rewritten.
    pub changed: bool,
    /// Rejection reasons for unexpanded calls or kernel arguments, keyed by their source span.
    pub rejections: HashMap<ByteSpan, KernelFnRejection>,
}

/// Expands non-recursive pure scalar user function calls inside every `std.par` kernel of
/// `program`, including calls to functions from other modules supplied in `imported`. A launch
/// whose kernel is device-safe but not expressible inline becomes an ordinary loop. `unsafe_kernels`
/// holds the kernels already reported as `E5010`.
pub fn expand_par_kernels(
    program: &mut MirProgram,
    imported: &ImportedKernelFns,
    unsafe_kernels: &HashSet<ByteSpan>,
) -> KernelExpansionResult {
    expand_par_kernels_for_target(program, imported, unsafe_kernels, false)
}

/// Expands kernels and lowers supported WASM launches to ordinary MIR loops.
pub fn expand_par_kernels_for_target(
    program: &mut MirProgram,
    imported: &ImportedKernelFns,
    unsafe_kernels: &HashSet<ByteSpan>,
    wasm: bool,
) -> KernelExpansionResult {
    let base_consts = eval_consts(program.imported_consts.iter().chain(&program.consts));
    let snapshot_fns: Vec<MirFn> = program.functions.clone();
    let mut cx = TemplateBuilder {
        fns: &snapshot_fns,
        base_consts: &base_consts,
        imported,
        unsafe_kernels,
        wasm,
        cache: HashMap::new(),
        safety: HashMap::new(),
        visiting: HashSet::new(),
    };
    let mut result = KernelExpansionResult::default();

    for f in &mut program.functions {
        if !f.sig.generic_params.is_empty() {
            continue;
        }
        let mut locals = std::mem::take(&mut f.locals);
        let mut changed = false;
        expand_outer_block(
            &mut f.body,
            &mut locals,
            &mut cx,
            &mut result.rejections,
            &mut changed,
        );
        f.locals = locals;
        result.changed |= changed;
    }
    for imp in &mut program.impls {
        if !imp.generic_params.is_empty() {
            continue;
        }
        for m in &mut imp.methods {
            if !m.sig.generic_params.is_empty() {
                continue;
            }
            let mut locals = std::mem::take(&mut m.locals);
            let mut changed = false;
            expand_outer_block(
                &mut m.body,
                &mut locals,
                &mut cx,
                &mut result.rejections,
                &mut changed,
            );
            m.locals = locals;
            result.changed |= changed;
        }
    }
    for t in &mut program.tests {
        let mut locals = std::mem::take(&mut t.locals);
        let mut changed = false;
        expand_outer_block(
            &mut t.body,
            &mut locals,
            &mut cx,
            &mut result.rejections,
            &mut changed,
        );
        t.locals = locals;
        result.changed |= changed;
    }

    result
}

/// Exports kernel-expansion templates (or rejection reasons) for every `pub fn` in
/// `program`, so importing modules can validate and expand calls to this module inside `std.par`.
pub fn export_kernel_fns(
    module_name: &str,
    program: &MirProgram,
    imported: &ImportedKernelFns,
) -> ImportedKernelFns {
    let base_consts = eval_consts(program.imported_consts.iter().chain(&program.consts));
    let mut cx = TemplateBuilder {
        fns: &program.functions,
        base_consts: &base_consts,
        imported,
        unsafe_kernels: &HashSet::new(),
        wasm: false,
        cache: HashMap::new(),
        safety: HashMap::new(),
        visiting: HashSet::new(),
    };
    let mut out = ImportedKernelFns::new();
    for f in &program.functions {
        if !f.sig.is_pub && !f.sig.is_synthesized() {
            continue;
        }
        let entry = cx.template_for(f.sig.id);
        out.insert((module_name.to_string(), f.sig.name.clone()), entry);
    }
    out
}

struct TemplateBuilder<'a> {
    wasm: bool,
    fns: &'a [MirFn],
    base_consts: &'a HashMap<String, ConstVal>,
    imported: &'a ImportedKernelFns,
    unsafe_kernels: &'a HashSet<ByteSpan>,
    cache: HashMap<FnId, Result<KernelFnTemplate, KernelFnRejection>>,
    /// Why each checked function breaks the device-safety rules, if it does.
    safety: HashMap<FnId, Option<String>>,
    visiting: HashSet<FnId>,
}

impl<'a> TemplateBuilder<'a> {
    fn fn_by_id(&self, id: FnId) -> Option<&'a MirFn> {
        self.fns
            .get(id.0)
            .filter(|f| f.sig.id == id)
            .or_else(|| self.fns.iter().find(|f| f.sig.id == id))
    }

    fn template_for(&mut self, id: FnId) -> Result<KernelFnTemplate, KernelFnRejection> {
        if let Some(cached) = self.cache.get(&id) {
            return cached.clone();
        }
        let Some(f) = self.fn_by_id(id) else {
            return Err(KernelFnRejection::Unsupported(
                "called function body is unavailable".to_string(),
            ));
        };
        if !self.visiting.insert(id) {
            return Err(KernelFnRejection::Unsafe(format!(
                "recursive call to '{}'",
                crate::source_method_name(&f.sig.name)
            )));
        }
        let res = self.build_template(f);
        self.visiting.remove(&id);
        // Only cache completed results outside an active recursion chain so a mutual cycle
        // never poisons an unrelated entry.
        if self.visiting.is_empty() {
            self.cache.insert(id, res.clone());
        }
        res
    }

    /// Why `f`, or a function it calls, breaks the device-safety rules.
    fn unsafe_reason(&mut self, f: &'a MirFn) -> Option<String> {
        if let Some(known) = self.safety.get(&f.sig.id) {
            return known.clone();
        }
        // A function that reaches itself is recursive, and so is every function that calls it.
        let recursive = format!(
            "recursive call to '{}'",
            crate::source_method_name(&f.sig.name)
        );
        self.safety.insert(f.sig.id, Some(recursive));
        let reason = self.find_unsafe_reason(f);
        self.safety.insert(f.sig.id, reason.clone());
        reason
    }

    fn find_unsafe_reason(&mut self, f: &'a MirFn) -> Option<String> {
        // Every type parameter stands for a scalar: each call checks its type arguments.
        let generics = f.sig.generic_params.iter();
        let as_scalars: HashMap<String, Ty> = generics.map(|g| (g.clone(), Ty::I64)).collect();
        let is_scalar = |ty: &Ty| is_kernel_scalar(&crate::monomorph::subst_ty(ty, &as_scalars));
        if let Some(p) = f.sig.params.iter().find(|p| !is_scalar(&p.ty)) {
            let (name, ty) = (&p.name, &p.ty);
            return Some(format!("parameter '{name}' has non-scalar type '{ty}'"));
        }
        if f.sig.return_type != Ty::Unit && !is_scalar(&f.sig.return_type) {
            return Some(format!("returns non-scalar type '{}'", f.sig.return_type));
        }
        let mut body = f.body.clone();
        crate::monomorph::subst_block(&mut body, &as_scalars);
        if let Some((_, reason)) = first_kernel_safety_violation_in_block(&body) {
            return Some(reason);
        }

        let clauses = f.contracts.iter();
        let mut callees: Vec<FnId> = clauses
            .flat_map(|c| std::iter::once(&c.check).chain(&c.olds))
            .map(|clause| clause.id)
            .collect();
        let mut foreign = None;
        visit_block_exprs(&f.body, &mut |e| match &e.kind {
            MirExprKind::Call {
                callee: MirCallee::Function(id),
                ..
            } => callees.push(*id),
            MirExprKind::Call {
                callee: MirCallee::ImportedFunction { module, name },
                ..
            } => {
                let key = (module.clone(), name.clone());
                if let Some(Err(KernelFnRejection::Unsafe(reason))) = self.imported.get(&key) {
                    foreign.get_or_insert_with(|| reason.clone());
                }
            }
            _ => {}
        });
        if foreign.is_some() {
            return foreign;
        }
        callees
            .into_iter()
            .find_map(|id| self.unsafe_reason(self.fn_by_id(id)?))
    }

    fn build_template(&mut self, f: &'a MirFn) -> Result<KernelFnTemplate, KernelFnRejection> {
        if let Some(reason) = self.unsafe_reason(f) {
            return Err(KernelFnRejection::Unsafe(reason));
        }
        if f.sig.is_async {
            return Err(KernelFnRejection::Unsupported(
                "calling an 'async' function".to_string(),
            ));
        }
        if !f.contracts.is_empty() {
            return Err(KernelFnRejection::Loop(
                "calling a function with 'requires'/'ensures' contracts".to_string(),
            ));
        }
        if f.sig.params.iter().any(|p| p.is_mut) {
            return Err(KernelFnRejection::Loop(
                "calling a function with a 'mut' parameter".to_string(),
            ));
        }
        if f.sig.return_type == Ty::Unit {
            return Err(KernelFnRejection::Loop(
                "calling a function without a result".to_string(),
            ));
        }
        let mut locals = f.locals.clone();
        let mut body = f.body.clone();
        let mut const_env = self.base_consts.clone();
        fold_consts_in_block(&mut body, &mut const_env);

        let mut budget = MAX_KERNEL_EXPAND_NODES;
        let mut expr = normalize_block_with_cont(
            &body.stmts,
            body.tail_expr.as_deref(),
            None,
            &f.sig.return_type,
            body.span,
            &mut budget,
        )?;

        self.expand_in_template_expr(&mut expr, &mut locals, &mut budget)?;

        // Operators depend on the types: a call of a generic function checks its instance.
        let generics = &f.sig.generic_params;
        if generics.is_empty()
            && let Some(err) = first_kernel_support_error(&expr, &HashMap::new())
        {
            return Err(err.rejection());
        }

        let param_ids: HashSet<LocalId> = f.sig.params.iter().map(|p| p.local_id).collect();
        let mut params = Vec::with_capacity(f.sig.params.len());
        for p in &f.sig.params {
            let info = locals
                .iter()
                .find(|l| l.id == p.local_id)
                .cloned()
                .ok_or_else(|| {
                    KernelFnRejection::Unsupported("missing parameter local info".to_string())
                })?;
            params.push(info);
        }
        let extra_locals: Vec<LocalInfo> = locals
            .into_iter()
            .filter(|l| !param_ids.contains(&l.id))
            .collect();

        Ok(KernelFnTemplate {
            generic_params: generics.clone(),
            params,
            extra_locals,
            body: expr,
        })
    }

    fn expand_in_template_expr(
        &mut self,
        expr: &mut MirExpr,
        locals: &mut Vec<LocalInfo>,
        budget: &mut usize,
    ) -> Result<(), KernelFnRejection> {
        if *budget == 0 {
            return Err(KernelFnRejection::Loop(
                "expanded kernel function exceeds size limit".to_string(),
            ));
        }
        *budget -= 1;

        match &mut expr.kind {
            MirExprKind::Unary { operand, .. } | MirExprKind::Try(operand) => {
                self.expand_in_template_expr(operand, locals, budget)?;
            }
            MirExprKind::Binary { left, right, .. } => {
                self.expand_in_template_expr(left, locals, budget)?;
                self.expand_in_template_expr(right, locals, budget)?;
            }
            MirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.expand_in_template_expr(condition, locals, budget)?;
                self.expand_in_template_block(then_branch, locals, budget)?;
                if let Some(eb) = else_branch {
                    self.expand_in_template_expr(eb, locals, budget)?;
                }
            }
            MirExprKind::Block(block) => {
                self.expand_in_template_block(block, locals, budget)?;
            }
            MirExprKind::Call { callee, args } => {
                match callee {
                    MirCallee::Method { receiver, .. }
                    | MirCallee::BuiltinFloatUnary(_, receiver)
                    | MirCallee::BuiltinFloatMinMax { receiver, .. }
                    | MirCallee::Dynamic(receiver) => {
                        self.expand_in_template_expr(receiver, locals, budget)?;
                    }
                    _ => {}
                }
                for arg in args.iter_mut() {
                    self.expand_in_template_expr(&mut arg.expr, locals, budget)?;
                }
                let call_span = expr.span;
                match callee {
                    MirCallee::Function(callee_id) => {
                        if self.visiting.len() >= MAX_KERNEL_CALL_DEPTH {
                            return Err(KernelFnRejection::Loop(
                                "kernel call nesting exceeds depth limit".to_string(),
                            ));
                        }
                        let callee_id = *callee_id;
                        let tpl = self.template_for(callee_id)?;
                        *expr =
                            instantiate_template(&tpl, args, &expr.ty, call_span, locals, None)?;
                    }
                    MirCallee::ImportedFunction { module, name } => {
                        if kernel_arg_index(module, name).is_some()
                            || avocet_ffi::is_foreign_module(module)
                            || is_host_std_module(module)
                        {
                            return Err(KernelFnRejection::Unsafe(format!(
                                "calls '{module}.{name}'"
                            )));
                        }
                        if self.visiting.len() >= MAX_KERNEL_CALL_DEPTH {
                            return Err(KernelFnRejection::Loop(
                                "kernel call nesting exceeds depth limit".to_string(),
                            ));
                        }
                        let key = (module.clone(), name.clone());
                        let tpl = match self.imported.get(&key) {
                            Some(Ok(tpl)) => tpl.clone(),
                            Some(Err(rej)) => return Err(rej.clone()),
                            None => {
                                return Err(KernelFnRejection::Unsupported(format!(
                                    "imported function '{module}.{name}' is unavailable for kernel expansion"
                                )));
                            }
                        };
                        *expr = instantiate_template(
                            &tpl,
                            args,
                            &expr.ty,
                            call_span,
                            locals,
                            Some(call_span),
                        )?;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn expand_in_template_block(
        &mut self,
        block: &mut MirBlock,
        locals: &mut Vec<LocalInfo>,
        budget: &mut usize,
    ) -> Result<(), KernelFnRejection> {
        for stmt in &mut block.stmts {
            match stmt {
                MirStmt::Let { value, .. } | MirStmt::Expr(value) => {
                    self.expand_in_template_expr(value, locals, budget)?;
                }
                MirStmt::Const(_) => {}
                _ => {}
            }
        }
        if let Some(tail) = &mut block.tail_expr {
            self.expand_in_template_expr(tail, locals, budget)?;
        }
        Ok(())
    }
}

fn first_kernel_safety_violation_in_block(block: &MirBlock) -> Option<(ByteSpan, String)> {
    for stmt in &block.stmts {
        let hit = match stmt {
            MirStmt::Let { value, .. }
            | MirStmt::Expr(value)
            | MirStmt::Defer { body: value, .. } => first_kernel_safety_violation_in_expr(value),
            MirStmt::Assign { target, value, .. } => first_kernel_safety_violation_in_expr(target)
                .or_else(|| first_kernel_safety_violation_in_expr(value)),
            MirStmt::Return { value: Some(v), .. } => first_kernel_safety_violation_in_expr(v),
            MirStmt::Assert {
                condition, message, ..
            } => first_kernel_safety_violation_in_expr(condition).or_else(|| {
                message
                    .as_ref()
                    .and_then(first_kernel_safety_violation_in_expr)
            }),
            MirStmt::While {
                condition, body, ..
            } => first_kernel_safety_violation_in_expr(condition)
                .or_else(|| first_kernel_safety_violation_in_block(body)),
            MirStmt::For { plan, body, .. } => {
                let mut found = None;
                plan.visit_exprs(|e| {
                    if found.is_none() {
                        found = first_kernel_safety_violation_in_expr(e);
                    }
                });
                found.or_else(|| first_kernel_safety_violation_in_block(body))
            }
            MirStmt::Const(_) | MirStmt::Return { value: None, .. } => None,
        };
        if hit.is_some() {
            return hit;
        }
    }
    block
        .tail_expr
        .as_deref()
        .and_then(first_kernel_safety_violation_in_expr)
}

fn first_kernel_safety_violation_in_expr(expr: &MirExpr) -> Option<(ByteSpan, String)> {
    let span = expr.span;
    let ty = &expr.ty;
    match &expr.kind {
        MirExprKind::StringLit(_) | MirExprKind::StringInterp(_) => {
            Some((span, "allocates a heap string".to_string()))
        }
        MirExprKind::ListLit(_)
        | MirExprKind::MapLit(_)
        | MirExprKind::StructLit { .. }
        | MirExprKind::Lambda { .. } => Some((span, format!("allocates '{ty}' on the heap"))),
        MirExprKind::TupleLit(_) | MirExprKind::EnumVariant { .. }
            if !is_kernel_scalar(ty) && *ty != Ty::Unit && !ty.is_error() =>
        {
            Some((span, format!("'{ty}' is not a device scalar")))
        }
        MirExprKind::ConstRef { .. } if !is_kernel_scalar(ty) && !ty.is_error() => {
            Some((span, format!("'{ty}' lives on the host heap")))
        }
        MirExprKind::FnRef(_) => Some((span, "creates a function value".to_string())),
        MirExprKind::AsyncBlock(_) => Some((span, "starts an async block".to_string())),
        MirExprKind::Call { callee, args } => {
            match callee {
                MirCallee::BuiltinPrint { newline } => {
                    let name = if *newline { "println" } else { "print" };
                    return Some((span, format!("calls host function '{name}'")));
                }
                MirCallee::BuiltinOk | MirCallee::BuiltinErr | MirCallee::BuiltinSome => {
                    return Some((span, format!("boxes a value into '{ty}'")));
                }
                MirCallee::Dynamic(_) => {
                    return Some((span, "calls a closure value".to_string()));
                }
                MirCallee::ImportedFunction { module, name } => {
                    if kernel_arg_index(module, name).is_some() {
                        return Some((span, format!("launches nested '{module}.{name}'")));
                    }
                    if avocet_ffi::is_foreign_module(module) || is_host_std_module(module) {
                        return Some((span, format!("calls host function '{module}.{name}'")));
                    }
                }
                _ => {}
            }
            if !is_kernel_scalar(ty) && *ty != Ty::Unit && !ty.is_error() {
                return Some((span, format!("produces heap type '{ty}'")));
            }
            if let MirCallee::Method { receiver, .. }
            | MirCallee::BuiltinFloatUnary(_, receiver)
            | MirCallee::BuiltinFloatMinMax { receiver, .. } = callee
                && let Some(hit) = first_kernel_safety_violation_in_expr(receiver)
            {
                return Some(hit);
            }
            for arg in args {
                if let Some(hit) = first_kernel_safety_violation_in_expr(&arg.expr) {
                    return Some(hit);
                }
            }
            None
        }
        MirExprKind::Unary { operand, .. }
        | MirExprKind::Try(operand)
        | MirExprKind::Old { inner: operand, .. }
        | MirExprKind::Field { base: operand, .. } => {
            first_kernel_safety_violation_in_expr(operand)
        }
        MirExprKind::Binary { left, right, .. }
        | MirExprKind::Index {
            base: left,
            index: right,
        } => first_kernel_safety_violation_in_expr(left)
            .or_else(|| first_kernel_safety_violation_in_expr(right)),
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => first_kernel_safety_violation_in_expr(condition)
            .or_else(|| first_kernel_safety_violation_in_block(then_branch))
            .or_else(|| {
                else_branch
                    .as_deref()
                    .and_then(first_kernel_safety_violation_in_expr)
            }),
        MirExprKind::Block(b) => first_kernel_safety_violation_in_block(b),
        MirExprKind::Match { scrutinee, arms } => first_kernel_safety_violation_in_expr(scrutinee)
            .or_else(|| {
                arms.iter().find_map(|arm| {
                    arm.guard
                        .as_ref()
                        .and_then(first_kernel_safety_violation_in_expr)
                        .or_else(|| first_kernel_safety_violation_in_expr(&arm.body))
                })
            }),
        _ => None,
    }
}

fn expand_outer_block(
    block: &mut MirBlock,
    caller_locals: &mut Vec<LocalInfo>,
    cx: &mut TemplateBuilder<'_>,
    rejections: &mut HashMap<ByteSpan, KernelFnRejection>,
    changed: &mut bool,
) {
    for stmt in &mut block.stmts {
        match stmt {
            MirStmt::Let { value, .. }
            | MirStmt::Expr(value)
            | MirStmt::Defer { body: value, .. } => {
                expand_outer_expr(value, caller_locals, cx, rejections, changed);
            }
            MirStmt::Assign { target, value, .. } => {
                expand_outer_expr(target, caller_locals, cx, rejections, changed);
                expand_outer_expr(value, caller_locals, cx, rejections, changed);
            }
            MirStmt::Return {
                value: Some(value), ..
            } => expand_outer_expr(value, caller_locals, cx, rejections, changed),
            MirStmt::Assert {
                condition, message, ..
            } => {
                expand_outer_expr(condition, caller_locals, cx, rejections, changed);
                if let Some(m) = message {
                    expand_outer_expr(m, caller_locals, cx, rejections, changed);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                expand_outer_expr(condition, caller_locals, cx, rejections, changed);
                expand_outer_block(body, caller_locals, cx, rejections, changed);
            }
            MirStmt::For { plan, body, .. } => {
                plan.visit_exprs_mut(|e| {
                    expand_outer_expr(e, caller_locals, cx, rejections, changed);
                });
                expand_outer_block(body, caller_locals, cx, rejections, changed);
            }
            MirStmt::Const(_) | MirStmt::Return { value: None, .. } => {}
        }
    }
    if let Some(tail) = &mut block.tail_expr {
        expand_outer_expr(tail, caller_locals, cx, rejections, changed);
    }
}

fn expand_outer_expr(
    expr: &mut MirExpr,
    caller_locals: &mut Vec<LocalInfo>,
    cx: &mut TemplateBuilder<'_>,
    rejections: &mut HashMap<ByteSpan, KernelFnRejection>,
    changed: &mut bool,
) {
    match &mut expr.kind {
        MirExprKind::Call { callee, args } => {
            if let MirCallee::ImportedFunction { module, name } = callee
                && let Some(kernel_idx) = kernel_arg_index(module, name)
            {
                let expected_params = if name == "map" { 1 } else { 2 };
                for (i, arg) in args.iter_mut().enumerate() {
                    if i == kernel_idx {
                        expand_kernel_arg(
                            &mut arg.expr,
                            expected_params,
                            caller_locals,
                            cx,
                            rejections,
                            changed,
                        );
                    } else {
                        expand_outer_expr(&mut arg.expr, caller_locals, cx, rejections, changed);
                    }
                }
                if needs_loop(
                    name,
                    args,
                    expr.span,
                    cx.unsafe_kernels,
                    rejections,
                    cx.wasm,
                ) {
                    let (name, args) = (name.clone(), std::mem::take(args));
                    *expr = run_as_loop(&name, args, &expr.ty, expr.span, caller_locals);
                    *changed = true;
                }
                return;
            }
            match callee {
                MirCallee::Method { receiver, .. }
                | MirCallee::BuiltinFloatUnary(_, receiver)
                | MirCallee::BuiltinFloatMinMax { receiver, .. }
                | MirCallee::Dynamic(receiver) => {
                    expand_outer_expr(receiver, caller_locals, cx, rejections, changed);
                }
                _ => {}
            }
            for arg in args {
                expand_outer_expr(&mut arg.expr, caller_locals, cx, rejections, changed);
            }
        }
        MirExprKind::Unary { operand, .. }
        | MirExprKind::Try(operand)
        | MirExprKind::Old { inner: operand, .. }
        | MirExprKind::Field { base: operand, .. }
        | MirExprKind::Lambda { body: operand, .. } => {
            expand_outer_expr(operand, caller_locals, cx, rejections, changed);
        }
        MirExprKind::Binary { left, right, .. }
        | MirExprKind::Index {
            base: left,
            index: right,
        } => {
            expand_outer_expr(left, caller_locals, cx, rejections, changed);
            expand_outer_expr(right, caller_locals, cx, rejections, changed);
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            expand_outer_expr(condition, caller_locals, cx, rejections, changed);
            expand_outer_block(then_branch, caller_locals, cx, rejections, changed);
            if let Some(eb) = else_branch {
                expand_outer_expr(eb, caller_locals, cx, rejections, changed);
            }
        }
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => {
            expand_outer_block(b, caller_locals, cx, rejections, changed);
        }
        MirExprKind::Match { scrutinee, arms } => {
            expand_outer_expr(scrutinee, caller_locals, cx, rejections, changed);
            for arm in arms {
                if let Some(g) = &mut arm.guard {
                    expand_outer_expr(g, caller_locals, cx, rejections, changed);
                }
                expand_outer_expr(&mut arm.body, caller_locals, cx, rejections, changed);
            }
        }
        MirExprKind::ListLit(es) | MirExprKind::TupleLit(es) => {
            for e in es {
                expand_outer_expr(e, caller_locals, cx, rejections, changed);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            for f in fields {
                expand_outer_expr(&mut f.value, caller_locals, cx, rejections, changed);
            }
        }
        MirExprKind::MapLit(entries) => {
            for e in entries {
                expand_outer_expr(&mut e.key, caller_locals, cx, rejections, changed);
                expand_outer_expr(&mut e.value, caller_locals, cx, rejections, changed);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for p in parts {
                if let MirStringPart::Expr { expr: e, .. } = p {
                    expand_outer_expr(e, caller_locals, cx, rejections, changed);
                }
            }
        }
        _ => {}
    }
}

/// Whether the kernel of a launch is device-safe but uses constructs that inline kernels lack.
fn needs_loop(
    name: &str,
    args: &[MirCallArg],
    span: ByteSpan,
    unsafe_kernels: &HashSet<ByteSpan>,
    rejections: &HashMap<ByteSpan, KernelFnRejection>,
    wasm: bool,
) -> bool {
    let is_unsafe = |span: &ByteSpan| {
        unsafe_kernels.contains(span)
            || matches!(rejections.get(span), Some(KernelFnRejection::Unsafe(_)))
    };
    if args.iter().any(|arg| is_unsafe(&arg.expr.span)) {
        return false;
    }
    let mut errors = Vec::new();
    validate_kernel_call(name, args, span, rejections, &mut errors);
    (wasm || !errors.is_empty()) && errors.iter().all(|error| error.as_loop)
}

/// Builds the nodes of [`run_as_loop`], all at the span of the launch.
struct LoopBuilder<'a> {
    locals: &'a mut Vec<LocalInfo>,
    span: ByteSpan,
}

impl LoopBuilder<'_> {
    fn expr(&self, kind: MirExprKind, ty: Ty) -> MirExpr {
        let span = self.span;
        MirExpr { kind, ty, span }
    }

    fn block(&self, stmts: Vec<MirStmt>, tail: Option<MirExpr>) -> MirBlock {
        MirBlock {
            stmts,
            ty: tail.as_ref().map_or(Ty::Unit, |tail| tail.ty.clone()),
            tail_expr: tail.map(Box::new),
            span: self.span,
            ends_return: false,
        }
    }

    fn local(&mut self, name: &str, ty: &Ty, is_mut: bool) -> MirExpr {
        let id = LocalId(self.locals.len());
        self.locals.push(LocalInfo {
            id,
            name: format!("__par_{name}_{}", id.0),
            ty: ty.clone(),
            is_mut,
            origin: BindingOrigin::Let {
                insert_mut_at: self.span.start,
            },
            decl_span: self.span,
            borrowed: false,
            inline_arg: false,
        });
        self.expr(MirExprKind::Local(id), ty.clone())
    }

    fn bind(&self, local: &MirExpr, value: MirExpr) -> MirStmt {
        MirStmt::Let {
            local_id: local_id(local),
            value,
            span: self.span,
        }
    }

    fn call(&self, callee: MirCallee, args: Vec<MirExpr>, ty: Ty) -> MirExpr {
        let args = args.into_iter().map(|expr| MirCallArg {
            pass_by_mut: false,
            span: expr.span,
            expr,
        });
        let args = args.collect();
        self.expr(MirExprKind::Call { callee, args }, ty)
    }

    fn method(&self, receiver: &MirExpr, name: &str, args: Vec<MirExpr>, ty: Ty) -> MirExpr {
        let callee = MirCallee::Method {
            receiver: Box::new(receiver.clone()),
            method: name.to_string(),
            is_mut_self: name == "push",
        };
        self.call(callee, args, ty)
    }

    /// The statements and the value of one call of `kernel` with `args`.
    fn apply(&self, kernel: &MirExpr, args: Vec<MirExpr>, ret: &Ty) -> (Vec<MirStmt>, MirExpr) {
        let callee = match &kernel.kind {
            MirExprKind::Lambda { params, body } => {
                let params = params.iter().map(|param| param.local_id);
                let lets = params.zip(args).map(|(local_id, value)| MirStmt::Let {
                    local_id,
                    value,
                    span: self.span,
                });
                return (lets.collect(), (**body).clone());
            }
            MirExprKind::FnRef(id) => MirCallee::Function(*id),
            MirExprKind::ConstRef { name, .. } => {
                let (module, name) = name.rsplit_once('.').unwrap_or(("", name));
                MirCallee::ImportedFunction {
                    module: module.to_string(),
                    name: name.to_string(),
                }
            }
            _ => unreachable!("only closures and functions are accepted as kernels"),
        };
        (Vec::new(), self.call(callee, args, ret.clone()))
    }
}

fn local_id(local: &MirExpr) -> LocalId {
    match local.kind {
        MirExprKind::Local(id) => id,
        _ => unreachable!("not a local"),
    }
}

/// The ordinary loop that computes `std.par.<name>(args)`. The kernel is ordinary code in it, so
/// every backend compiles its loops, `mut` variables, contracts and calls as it does elsewhere.
fn run_as_loop(
    name: &str,
    args: Vec<MirCallArg>,
    ty: &Ty,
    span: ByteSpan,
    locals: &mut Vec<LocalInfo>,
) -> MirExpr {
    let mut b = LoopBuilder { locals, span };
    let mut args = args.into_iter().map(|arg| arg.expr);
    let mut next = || args.next().expect("validated argument count");
    let elem = |list: &MirExpr| match &list.ty {
        Ty::List(elem) => (**elem).clone(),
        _ => Ty::Error,
    };

    let source = next();
    let item_ty = elem(&source);
    let items = b.local("items", &source.ty, false);
    let mut stmts = vec![b.bind(&items, source)];
    // The second list of `zip_map` or the initial value of `reduce`.
    let second = (name != "map").then(&mut next);
    let kernel = next();

    let result = b.local("result", ty, true);
    let ret = match (name, ty) {
        ("reduce", _) => ty.clone(),
        (_, Ty::List(elem)) => (**elem).clone(),
        _ => Ty::Error,
    };
    let store = |b: &LoopBuilder<'_>, args: Vec<MirExpr>| {
        let (mut stmts, value) = b.apply(&kernel, args, &ret);
        stmts.push(if name == "reduce" {
            MirStmt::Assign {
                target: result.clone(),
                op: AssignOp::Assign,
                value,
                span,
            }
        } else {
            MirStmt::Expr(b.method(&result, "push", vec![value], Ty::Unit))
        });
        b.block(stmts, None)
    };

    let (binding, plan, body) = match (name, second) {
        ("zip_map", Some(other)) => {
            let others = b.local("others", &other.ty, false);
            stmts.push(b.bind(&others, other));
            // `requires a.len == b.len` of `zip_map`.
            let other = vec![others.clone()];
            let check = b.method(&items, CHECK_EQUAL_LENGTHS, other, Ty::Unit);
            stmts.push(MirStmt::Expr(check));

            let index = b.local("index", &Ty::I64, false);
            let at = |list: &MirExpr| {
                let (base, index) = (Box::new(list.clone()), Box::new(index.clone()));
                b.expr(MirExprKind::Index { base, index }, elem(list))
            };
            let body = store(&b, vec![at(&items), at(&others)]);
            let range = MirRange {
                start: b.expr(MirExprKind::IntLit("0".to_string()), Ty::I64),
                end: b.method(&items, "len", Vec::new(), Ty::I64),
                step: None,
                ty: Ty::I64,
                span,
            };
            (index, MirIterationPlan::over_range(range), body)
        }
        (_, second) => {
            let item = b.local("item", &item_ty, false);
            let mut args = vec![item.clone()];
            if let Some(init) = second {
                stmts.push(b.bind(&result, init));
                args.insert(0, result.clone());
            }
            let body = store(&b, args);
            (item, MirIterationPlan::over_list(items, item_ty), body)
        }
    };
    if name != "reduce" {
        stmts.push(b.bind(
            &result,
            b.expr(MirExprKind::ListLit(Vec::new()), ty.clone()),
        ));
    }
    stmts.push(MirStmt::For {
        pattern: HirPattern {
            kind: HirPatternKind::Binding(local_id(&binding)),
            ty: binding.ty.clone(),
            span,
        },
        plan,
        body,
        span,
    });
    let block = b.block(stmts, Some(result));
    b.expr(MirExprKind::Block(block), ty.clone())
}

fn expand_kernel_arg(
    arg: &mut MirExpr,
    expected_params: usize,
    caller_locals: &mut Vec<LocalInfo>,
    cx: &mut TemplateBuilder<'_>,
    rejections: &mut HashMap<ByteSpan, KernelFnRejection>,
    changed: &mut bool,
) {
    let arg_span = arg.span;
    match &mut arg.kind {
        MirExprKind::Lambda { body, .. } => {
            expand_kernel_expr(body, caller_locals, cx, rejections, changed);
        }
        MirExprKind::FnRef(fn_id) => {
            let fn_id = *fn_id;
            match cx.template_for(fn_id) {
                Ok(tpl) if tpl.params.len() == expected_params => {
                    match wrap_template_as_lambda(&tpl, arg_span, &arg.ty, caller_locals, None) {
                        Ok(lambda) => {
                            *arg = lambda;
                            *changed = true;
                        }
                        Err(rej) => {
                            rejections.insert(arg_span, rej);
                        }
                    }
                }
                Ok(_) => {
                    rejections.insert(
                        arg_span,
                        KernelFnRejection::Unsupported(format!(
                            "expected a function taking {expected_params} parameter(s)"
                        )),
                    );
                }
                Err(rej) => {
                    rejections.insert(arg_span, rej);
                }
            }
        }
        MirExprKind::ConstRef { name, .. } if matches!(arg.ty, Ty::Fn { .. }) => {
            let name = name.clone();
            if let Some((module, fn_name)) = name.rsplit_once('.') {
                let key = (module.to_string(), fn_name.to_string());
                match cx.imported.get(&key).cloned() {
                    Some(Ok(tpl)) if tpl.params.len() == expected_params => {
                        match wrap_template_as_lambda(
                            &tpl,
                            arg_span,
                            &arg.ty,
                            caller_locals,
                            Some(arg_span),
                        ) {
                            Ok(lambda) => {
                                *arg = lambda;
                                *changed = true;
                            }
                            Err(rej) => {
                                rejections.insert(arg_span, rej);
                            }
                        }
                    }
                    Some(Ok(_)) => {
                        rejections.insert(
                            arg_span,
                            KernelFnRejection::Unsupported(format!(
                                "expected a function taking {expected_params} parameter(s)"
                            )),
                        );
                    }
                    Some(Err(rej)) => {
                        rejections.insert(arg_span, rej);
                    }
                    None => {
                        rejections.insert(
                            arg_span,
                            KernelFnRejection::Unsupported(format!(
                                "imported function '{name}' is unavailable for kernel expansion"
                            )),
                        );
                    }
                }
            }
        }
        _ => {}
    }
}

fn wrap_template_as_lambda(
    tpl: &KernelFnTemplate,
    span: ByteSpan,
    fn_ty: &Ty,
    caller_locals: &mut Vec<LocalInfo>,
    span_override: Option<ByteSpan>,
) -> Result<MirExpr, KernelFnRejection> {
    let types: Vec<Ty> = match fn_ty {
        Ty::Fn { params, .. } if params.len() == tpl.params.len() => params.clone(),
        _ => tpl.params.iter().map(|p| p.ty.clone()).collect(),
    };
    let ret_ty = match fn_ty {
        Ty::Fn { ret, .. } => ret.as_ref(),
        _ => &tpl.body.ty,
    };
    let mut lambda_params = Vec::with_capacity(tpl.params.len());
    let mut call_args = Vec::with_capacity(tpl.params.len());
    for (p, ty) in tpl.params.iter().zip(types) {
        let local_id = LocalId(caller_locals.len());
        caller_locals.push(LocalInfo {
            id: local_id,
            name: format!("__par_arg_{}_{}", p.name, local_id.0),
            ty: ty.clone(),
            is_mut: false,
            origin: BindingOrigin::Param {
                insert_mut_at: span.start,
            },
            decl_span: span,
            borrowed: false,
            inline_arg: false,
        });
        lambda_params.push(HirLambdaParam {
            local_id,
            name: p.name.clone(),
            is_mut: false,
            ty: ty.clone(),
            span,
        });
        call_args.push(MirCallArg {
            expr: MirExpr {
                kind: MirExprKind::Local(local_id),
                ty: ty.clone(),
                span,
            },
            pass_by_mut: false,
            span,
        });
    }
    let body = instantiate_template(tpl, &call_args, ret_ty, span, caller_locals, span_override)?;
    Ok(MirExpr {
        kind: MirExprKind::Lambda {
            params: lambda_params,
            body: Box::new(body),
        },
        ty: fn_ty.clone(),
        span,
    })
}

fn expand_kernel_block(
    block: &mut MirBlock,
    caller_locals: &mut Vec<LocalInfo>,
    cx: &mut TemplateBuilder<'_>,
    rejections: &mut HashMap<ByteSpan, KernelFnRejection>,
    changed: &mut bool,
) {
    for stmt in &mut block.stmts {
        match stmt {
            MirStmt::Let { value, .. } | MirStmt::Expr(value) => {
                expand_kernel_expr(value, caller_locals, cx, rejections, changed);
            }
            MirStmt::Const(_) => {}
            _ => {}
        }
    }
    if let Some(tail) = &mut block.tail_expr {
        expand_kernel_expr(tail, caller_locals, cx, rejections, changed);
    }
}

fn expand_kernel_expr(
    expr: &mut MirExpr,
    caller_locals: &mut Vec<LocalInfo>,
    cx: &mut TemplateBuilder<'_>,
    rejections: &mut HashMap<ByteSpan, KernelFnRejection>,
    changed: &mut bool,
) {
    match &mut expr.kind {
        MirExprKind::Unary { operand, .. } | MirExprKind::Try(operand) => {
            expand_kernel_expr(operand, caller_locals, cx, rejections, changed);
        }
        MirExprKind::Binary { left, right, .. } => {
            expand_kernel_expr(left, caller_locals, cx, rejections, changed);
            expand_kernel_expr(right, caller_locals, cx, rejections, changed);
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            expand_kernel_expr(condition, caller_locals, cx, rejections, changed);
            expand_kernel_block(then_branch, caller_locals, cx, rejections, changed);
            if let Some(eb) = else_branch {
                expand_kernel_expr(eb, caller_locals, cx, rejections, changed);
            }
        }
        MirExprKind::Block(b) => {
            expand_kernel_block(b, caller_locals, cx, rejections, changed);
        }
        MirExprKind::Call { callee, args } => {
            match callee {
                MirCallee::Method { receiver, .. }
                | MirCallee::BuiltinFloatUnary(_, receiver)
                | MirCallee::BuiltinFloatMinMax { receiver, .. }
                | MirCallee::Dynamic(receiver) => {
                    expand_kernel_expr(receiver, caller_locals, cx, rejections, changed);
                }
                _ => {}
            }
            for arg in args.iter_mut() {
                expand_kernel_expr(&mut arg.expr, caller_locals, cx, rejections, changed);
            }
            let call_span = expr.span;
            match callee {
                MirCallee::Function(callee_id) => {
                    let callee_id = *callee_id;
                    match cx.template_for(callee_id) {
                        Ok(tpl) => {
                            match instantiate_template(
                                &tpl,
                                args,
                                &expr.ty,
                                call_span,
                                caller_locals,
                                None,
                            ) {
                                Ok(expanded) => {
                                    *expr = expanded;
                                    *changed = true;
                                }
                                Err(rej) => {
                                    rejections.insert(call_span, rej);
                                }
                            }
                        }
                        Err(rej) => {
                            rejections.insert(call_span, rej);
                        }
                    }
                }
                MirCallee::ImportedFunction { module, name } => {
                    if kernel_arg_index(module, name).is_some()
                        || avocet_ffi::is_foreign_module(module)
                        || is_host_std_module(module)
                    {
                        return;
                    }
                    let key = (module.clone(), name.clone());
                    match cx.imported.get(&key).cloned() {
                        Some(Ok(tpl)) => {
                            match instantiate_template(
                                &tpl,
                                args,
                                &expr.ty,
                                call_span,
                                caller_locals,
                                Some(call_span),
                            ) {
                                Ok(expanded) => {
                                    *expr = expanded;
                                    *changed = true;
                                }
                                Err(rej) => {
                                    rejections.insert(call_span, rej);
                                }
                            }
                        }
                        Some(Err(rej)) => {
                            rejections.insert(call_span, rej);
                        }
                        None => {
                            rejections.insert(
                                call_span,
                                KernelFnRejection::Unsupported(format!(
                                    "imported function '{module}.{name}' is unavailable for kernel expansion"
                                )),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// The template of a generic function with the types of one call.
fn template_instance(
    tpl: &KernelFnTemplate,
    args: &[MirCallArg],
    ret_ty: &Ty,
) -> Result<KernelFnTemplate, KernelFnRejection> {
    let types = || args.iter().map(|a| &a.expr.ty);
    // A type parameter of an enclosing generic function is checked where that one is called.
    let is_open = |ty: &Ty| matches!(ty, Ty::Named { args, .. } if args.is_empty());
    if let Some(reason) =
        tpl.unsafe_type_arg(types(), ret_ty, |ty| is_kernel_scalar(ty) || is_open(ty))
    {
        return Err(KernelFnRejection::Unsafe(reason));
    }
    let subst = tpl.type_args(types(), ret_ty);
    let mut instance = tpl.clone();
    instance.generic_params.clear();
    for local in instance.params.iter_mut().chain(&mut instance.extra_locals) {
        local.ty = crate::monomorph::subst_ty(&local.ty, &subst);
    }
    crate::monomorph::subst_expr(&mut instance.body, &subst);
    if !subst.values().any(is_open)
        && let Some(err) = first_kernel_support_error(&instance.body, &HashMap::new())
    {
        return Err(err.rejection());
    }
    Ok(instance)
}

fn instantiate_template(
    tpl: &KernelFnTemplate,
    args: &[MirCallArg],
    ret_ty: &Ty,
    call_span: ByteSpan,
    caller_locals: &mut Vec<LocalInfo>,
    span_override: Option<ByteSpan>,
) -> Result<MirExpr, KernelFnRejection> {
    if args.len() != tpl.params.len() {
        return Err(KernelFnRejection::Unsupported(
            "argument count mismatch".to_string(),
        ));
    }
    let instance;
    let tpl = if tpl.generic_params.is_empty() {
        tpl
    } else {
        instance = template_instance(tpl, args, ret_ty)?;
        &instance
    };
    let mut local_remap: HashMap<usize, LocalId> = HashMap::new();
    let mut stmts: Vec<MirStmt> = Vec::with_capacity(tpl.params.len());

    // Bind every argument left-to-right into a fresh local so each argument is evaluated once.
    for (p_info, arg) in tpl.params.iter().zip(args.iter()) {
        let new_id = LocalId(caller_locals.len());
        local_remap.insert(p_info.id.0, new_id);
        caller_locals.push(LocalInfo {
            id: new_id,
            name: format!("__par_{}_{}", p_info.name, new_id.0),
            ty: p_info.ty.clone(),
            is_mut: false,
            origin: BindingOrigin::Let {
                insert_mut_at: arg.span.start,
            },
            decl_span: arg.span,
            borrowed: false,
            inline_arg: false,
        });
        stmts.push(MirStmt::Let {
            local_id: new_id,
            value: arg.expr.clone(),
            span: arg.span,
        });
    }

    for l_info in &tpl.extra_locals {
        let new_id = LocalId(caller_locals.len());
        local_remap.insert(l_info.id.0, new_id);
        caller_locals.push(LocalInfo {
            id: new_id,
            name: format!("__par_{}_{}", l_info.name, new_id.0),
            ty: l_info.ty.clone(),
            is_mut: false,
            origin: BindingOrigin::Let {
                insert_mut_at: call_span.start,
            },
            decl_span: call_span,
            borrowed: false,
            inline_arg: false,
        });
    }

    let expanded = remap_expr(&tpl.body, &local_remap, span_override);
    if stmts.is_empty() {
        return Ok(expanded);
    }
    let ty = expanded.ty.clone();
    Ok(match expanded.kind {
        MirExprKind::Block(mut block) => {
            stmts.extend(block.stmts);
            block.stmts = stmts;
            MirExpr {
                kind: MirExprKind::Block(block),
                ty,
                span: call_span,
            }
        }
        _ => MirExpr {
            kind: MirExprKind::Block(MirBlock {
                stmts,
                tail_expr: Some(Box::new(expanded)),
                ty: ty.clone(),
                span: call_span,
                ends_return: false,
            }),
            ty,
            span: call_span,
        },
    })
}

// ---------------------------------------------------------------------------------------------
// Early `return` normalization for scalar kernel functions
// ---------------------------------------------------------------------------------------------

fn block_always_returns(block: &MirBlock) -> bool {
    if block.ends_return {
        return false;
    }
    for stmt in &block.stmts {
        match stmt {
            MirStmt::Return { .. } => return true,
            MirStmt::Expr(e) if expr_always_returns(e) => return true,
            _ => {}
        }
    }
    block.tail_expr.as_deref().is_some_and(expr_always_returns)
}

fn expr_always_returns(expr: &MirExpr) -> bool {
    match &expr.kind {
        MirExprKind::Block(b) => block_always_returns(b),
        MirExprKind::If {
            then_branch,
            else_branch: Some(else_expr),
            ..
        } => block_always_returns(then_branch) && expr_always_returns(else_expr),
        _ => false,
    }
}

fn prepend_stmt(stmt: MirStmt, expr: MirExpr, ret_ty: &Ty, span: ByteSpan) -> MirExpr {
    match expr.kind {
        MirExprKind::Block(mut block) => {
            block.stmts.insert(0, stmt);
            MirExpr {
                kind: MirExprKind::Block(block),
                ty: ret_ty.clone(),
                span,
            }
        }
        _ => MirExpr {
            kind: MirExprKind::Block(MirBlock {
                stmts: vec![stmt],
                tail_expr: Some(Box::new(expr)),
                ty: ret_ty.clone(),
                span,
                ends_return: false,
            }),
            ty: ret_ty.clone(),
            span,
        },
    }
}

fn expr_as_block(expr: MirExpr, ret_ty: &Ty, span: ByteSpan) -> MirBlock {
    match expr.kind {
        MirExprKind::Block(block) => block,
        _ => MirBlock {
            stmts: Vec::new(),
            tail_expr: Some(Box::new(expr)),
            ty: ret_ty.clone(),
            span,
            ends_return: false,
        },
    }
}

fn normalize_block_with_cont(
    stmts: &[MirStmt],
    tail: Option<&MirExpr>,
    cont: Option<&MirExpr>,
    ret_ty: &Ty,
    block_span: ByteSpan,
    budget: &mut usize,
) -> Result<MirExpr, KernelFnRejection> {
    if *budget == 0 {
        return Err(KernelFnRejection::Loop(
            "expanded kernel function exceeds size limit".to_string(),
        ));
    }
    *budget -= 1;

    let Some((first, rest)) = stmts.split_first() else {
        if let Some(tail_expr) = tail {
            if !tail_expr.leaves_function() {
                return Ok(match cont {
                    None => tail_expr.clone(),
                    Some(next) => prepend_stmt(
                        MirStmt::Expr(tail_expr.clone()),
                        next.clone(),
                        ret_ty,
                        block_span,
                    ),
                });
            }
            return normalize_returning_expr(tail_expr, cont, ret_ty, budget);
        }
        return cont.cloned().ok_or_else(|| {
            KernelFnRejection::Loop("function path without return value".to_string())
        });
    };

    match first {
        MirStmt::Const(_) => {
            normalize_block_with_cont(rest, tail, cont, ret_ty, block_span, budget)
        }
        MirStmt::Return { value: Some(v), .. } => {
            if v.leaves_function() {
                normalize_returning_expr(v, None, ret_ty, budget)
            } else {
                Ok(v.clone())
            }
        }
        MirStmt::Return { value: None, .. } => Err(KernelFnRejection::Loop(
            "unit return in scalar kernel function".to_string(),
        )),
        MirStmt::Let {
            local_id,
            value,
            span,
        } => {
            if !value.leaves_function() {
                let next = normalize_block_with_cont(rest, tail, cont, ret_ty, block_span, budget)?;
                return Ok(prepend_stmt(
                    MirStmt::Let {
                        local_id: *local_id,
                        value: value.clone(),
                        span: *span,
                    },
                    next,
                    ret_ty,
                    block_span,
                ));
            }
            // Support `let x = if cond { return a } else { v }` / `if cond { v } else { return a }`.
            if let MirExprKind::If {
                condition,
                then_branch,
                else_branch: Some(else_expr),
            } = &value.kind
                && !condition.leaves_function()
            {
                let next = normalize_block_with_cont(rest, tail, cont, ret_ty, block_span, budget)?;
                if block_always_returns(then_branch) && !else_expr.leaves_function() {
                    let then_v = normalize_block_with_cont(
                        &then_branch.stmts,
                        then_branch.tail_expr.as_deref(),
                        None,
                        ret_ty,
                        then_branch.span,
                        budget,
                    )?;
                    let else_v = prepend_stmt(
                        MirStmt::Let {
                            local_id: *local_id,
                            value: (**else_expr).clone(),
                            span: *span,
                        },
                        next,
                        ret_ty,
                        else_expr.span,
                    );
                    return Ok(MirExpr {
                        kind: MirExprKind::If {
                            condition: condition.clone(),
                            then_branch: expr_as_block(then_v, ret_ty, then_branch.span),
                            else_branch: Some(Box::new(else_v)),
                        },
                        ty: ret_ty.clone(),
                        span: value.span,
                    });
                }
                if expr_always_returns(else_expr) && !then_branch.leaves_function() {
                    let then_val = MirExpr {
                        kind: MirExprKind::Block(then_branch.clone()),
                        ty: then_branch.ty.clone(),
                        span: then_branch.span,
                    };
                    let then_v = prepend_stmt(
                        MirStmt::Let {
                            local_id: *local_id,
                            value: then_val,
                            span: *span,
                        },
                        next,
                        ret_ty,
                        then_branch.span,
                    );
                    let else_v = normalize_returning_expr(else_expr, None, ret_ty, budget)?;
                    return Ok(MirExpr {
                        kind: MirExprKind::If {
                            condition: condition.clone(),
                            then_branch: expr_as_block(then_v, ret_ty, then_branch.span),
                            else_branch: Some(Box::new(else_v)),
                        },
                        ty: ret_ty.clone(),
                        span: value.span,
                    });
                }
            }
            Err(KernelFnRejection::Loop(
                "diverging 'return' inside 'let' initializer".to_string(),
            ))
        }
        MirStmt::Expr(expr) => {
            if !expr.leaves_function() {
                let next = normalize_block_with_cont(rest, tail, cont, ret_ty, block_span, budget)?;
                return Ok(prepend_stmt(
                    MirStmt::Expr(expr.clone()),
                    next,
                    ret_ty,
                    block_span,
                ));
            }
            let next_cont = if rest.is_empty() && tail.is_none() {
                cont.cloned()
            } else if expr_always_returns(expr) {
                None
            } else {
                Some(normalize_block_with_cont(
                    rest, tail, cont, ret_ty, block_span, budget,
                )?)
            };
            normalize_returning_expr(expr, next_cont.as_ref(), ret_ty, budget)
        }
        MirStmt::Assign { .. } => Err(KernelFnRejection::Loop(
            "mutable variable assignment".to_string(),
        )),
        MirStmt::While { .. } => Err(KernelFnRejection::Loop("'while' loop".to_string())),
        MirStmt::For { .. } => Err(KernelFnRejection::Loop("'for' loop".to_string())),
        MirStmt::Assert { .. } => Err(KernelFnRejection::Loop("'assert' statement".to_string())),
        MirStmt::Defer { .. } => Err(KernelFnRejection::Loop("'defer' statement".to_string())),
    }
}

fn normalize_returning_expr(
    expr: &MirExpr,
    cont: Option<&MirExpr>,
    ret_ty: &Ty,
    budget: &mut usize,
) -> Result<MirExpr, KernelFnRejection> {
    if *budget == 0 {
        return Err(KernelFnRejection::Loop(
            "expanded kernel function exceeds size limit".to_string(),
        ));
    }
    *budget -= 1;

    match &expr.kind {
        MirExprKind::Block(b) => normalize_block_with_cont(
            &b.stmts,
            b.tail_expr.as_deref(),
            cont,
            ret_ty,
            b.span,
            budget,
        ),
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            if condition.leaves_function() {
                return Err(KernelFnRejection::Loop(
                    "'return' inside 'if' condition".to_string(),
                ));
            }
            let then_expr = normalize_block_with_cont(
                &then_branch.stmts,
                then_branch.tail_expr.as_deref(),
                cont,
                ret_ty,
                then_branch.span,
                budget,
            )?;
            let else_expr = match else_branch {
                Some(eb) => {
                    if eb.leaves_function() {
                        normalize_returning_expr(eb, cont, ret_ty, budget)?
                    } else if let MirExprKind::Block(b) = &eb.kind {
                        normalize_block_with_cont(
                            &b.stmts,
                            b.tail_expr.as_deref(),
                            cont,
                            ret_ty,
                            b.span,
                            budget,
                        )?
                    } else if let Some(next) = cont {
                        prepend_stmt(MirStmt::Expr((**eb).clone()), next.clone(), ret_ty, eb.span)
                    } else {
                        (**eb).clone()
                    }
                }
                None => cont.cloned().ok_or_else(|| {
                    KernelFnRejection::Loop("missing 'else' branch for returning 'if'".to_string())
                })?,
            };
            Ok(MirExpr {
                kind: MirExprKind::If {
                    condition: condition.clone(),
                    then_branch: expr_as_block(then_expr, ret_ty, then_branch.span),
                    else_branch: Some(Box::new(else_expr)),
                },
                ty: ret_ty.clone(),
                span: expr.span,
            })
        }
        _ => Err(KernelFnRejection::Loop(
            "nested 'return' expression".to_string(),
        )),
    }
}

// ---------------------------------------------------------------------------------------------
// Scalar constant folding inside kernel function templates
// ---------------------------------------------------------------------------------------------

fn fold_consts_in_block(block: &mut MirBlock, env: &mut HashMap<String, ConstVal>) {
    let mut scoped = env.clone();
    for stmt in &mut block.stmts {
        match stmt {
            MirStmt::Const(c) => {
                if let Ok(val) = eval_const_expr(&c.value, &|name, _| scoped.get(name).cloned()) {
                    scoped.insert(c.name.clone(), val);
                }
            }
            MirStmt::Let { value, .. }
            | MirStmt::Expr(value)
            | MirStmt::Defer { body: value, .. } => fold_consts_in_expr(value, &scoped),
            MirStmt::Assign { target, value, .. } => {
                fold_consts_in_expr(target, &scoped);
                fold_consts_in_expr(value, &scoped);
            }
            MirStmt::Return {
                value: Some(value), ..
            } => fold_consts_in_expr(value, &scoped),
            MirStmt::Assert {
                condition, message, ..
            } => {
                fold_consts_in_expr(condition, &scoped);
                if let Some(m) = message {
                    fold_consts_in_expr(m, &scoped);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                fold_consts_in_expr(condition, &scoped);
                fold_consts_in_block(body, &mut scoped);
            }
            MirStmt::For { plan, body, .. } => {
                plan.visit_exprs_mut(|e| fold_consts_in_expr(e, &scoped));
                fold_consts_in_block(body, &mut scoped);
            }
            MirStmt::Return { value: None, .. } => {}
        }
    }
    if let Some(tail) = &mut block.tail_expr {
        fold_consts_in_expr(tail, &scoped);
    }
}

fn fold_consts_in_expr(expr: &mut MirExpr, env: &HashMap<String, ConstVal>) {
    match &mut expr.kind {
        MirExprKind::ConstRef { name, .. } => {
            if let Some(val) = env.get(name) {
                match (val, &expr.ty) {
                    (ConstVal::Int(n), Ty::Bool) => expr.kind = MirExprKind::BoolLit(*n != 0),
                    (ConstVal::Int(n), Ty::U64) => {
                        expr.kind = MirExprKind::IntLit((*n as u64).to_string());
                    }
                    (ConstVal::Int(n), ty) if ty.is_int() => {
                        expr.kind = MirExprKind::IntLit(n.to_string());
                    }
                    (ConstVal::F32(v), Ty::F32) => {
                        expr.kind = MirExprKind::FloatLit(format!("{v:?}"));
                    }
                    (ConstVal::F64(v), Ty::F64) => {
                        expr.kind = MirExprKind::FloatLit(format!("{v:?}"));
                    }
                    _ => {}
                }
            }
        }
        MirExprKind::Unary { operand, .. }
        | MirExprKind::Try(operand)
        | MirExprKind::Old { inner: operand, .. }
        | MirExprKind::Field { base: operand, .. }
        | MirExprKind::Lambda { body: operand, .. } => fold_consts_in_expr(operand, env),
        MirExprKind::Binary { left, right, .. }
        | MirExprKind::Index {
            base: left,
            index: right,
        } => {
            fold_consts_in_expr(left, env);
            fold_consts_in_expr(right, env);
        }
        MirExprKind::Call { callee, args } => {
            match callee {
                MirCallee::Method { receiver, .. }
                | MirCallee::BuiltinFloatUnary(_, receiver)
                | MirCallee::BuiltinFloatMinMax { receiver, .. }
                | MirCallee::Dynamic(receiver) => fold_consts_in_expr(receiver, env),
                _ => {}
            }
            for arg in args {
                fold_consts_in_expr(&mut arg.expr, env);
            }
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            fold_consts_in_expr(condition, env);
            let mut sub = env.clone();
            fold_consts_in_block(then_branch, &mut sub);
            if let Some(eb) = else_branch {
                fold_consts_in_expr(eb, env);
            }
        }
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => {
            let mut sub = env.clone();
            fold_consts_in_block(b, &mut sub);
        }
        MirExprKind::Match { scrutinee, arms } => {
            fold_consts_in_expr(scrutinee, env);
            for arm in arms {
                if let Some(g) = &mut arm.guard {
                    fold_consts_in_expr(g, env);
                }
                fold_consts_in_expr(&mut arm.body, env);
            }
        }
        MirExprKind::ListLit(es) | MirExprKind::TupleLit(es) => {
            for e in es {
                fold_consts_in_expr(e, env);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            for f in fields {
                fold_consts_in_expr(&mut f.value, env);
            }
        }
        MirExprKind::MapLit(entries) => {
            for e in entries {
                fold_consts_in_expr(&mut e.key, env);
                fold_consts_in_expr(&mut e.value, env);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for p in parts {
                if let MirStringPart::Expr { expr: e, .. } = p {
                    fold_consts_in_expr(e, env);
                }
            }
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------------------------
// Local ID remapping (with optional cross-module span rewrite)
// ---------------------------------------------------------------------------------------------

fn remap_block(
    block: &MirBlock,
    map: &HashMap<usize, LocalId>,
    span_override: Option<ByteSpan>,
) -> MirBlock {
    MirBlock {
        stmts: block
            .stmts
            .iter()
            .map(|s| remap_stmt(s, map, span_override))
            .collect(),
        tail_expr: block
            .tail_expr
            .as_deref()
            .map(|e| Box::new(remap_expr(e, map, span_override))),
        ty: block.ty.clone(),
        span: span_override.unwrap_or(block.span),
        ends_return: block.ends_return,
    }
}

fn remap_iteration_plan(
    plan: &MirIterationPlan,
    map: &HashMap<usize, LocalId>,
    span_override: Option<ByteSpan>,
) -> MirIterationPlan {
    let source = match &plan.source {
        MirIterationSource::Expression(expr) => {
            MirIterationSource::Expression(remap_expr(expr, map, span_override))
        }
        MirIterationSource::Range(range) => MirIterationSource::Range(MirRange {
            start: remap_expr(&range.start, map, span_override),
            end: remap_expr(&range.end, map, span_override),
            step: range
                .step
                .as_ref()
                .map(|step| remap_expr(step, map, span_override)),
            ty: range.ty.clone(),
            span: span_override.unwrap_or(range.span),
        }),
    };
    MirIterationPlan {
        source,
        item_type: plan.item_type.clone(),
        order: plan.order,
        access: plan.access,
        effects: plan.effects.clone(),
        adapters: plan.adapters.clone(),
    }
}

fn remap_stmt(
    stmt: &MirStmt,
    map: &HashMap<usize, LocalId>,
    span_override: Option<ByteSpan>,
) -> MirStmt {
    match stmt {
        MirStmt::Let {
            local_id,
            value,
            span,
        } => MirStmt::Let {
            local_id: map.get(&local_id.0).copied().unwrap_or(*local_id),
            value: remap_expr(value, map, span_override),
            span: span_override.unwrap_or(*span),
        },
        MirStmt::Assign {
            target,
            op,
            value,
            span,
        } => MirStmt::Assign {
            target: remap_expr(target, map, span_override),
            op: *op,
            value: remap_expr(value, map, span_override),
            span: span_override.unwrap_or(*span),
        },
        MirStmt::Return { value, span } => MirStmt::Return {
            value: value.as_ref().map(|v| remap_expr(v, map, span_override)),
            span: span_override.unwrap_or(*span),
        },
        MirStmt::Expr(e) => MirStmt::Expr(remap_expr(e, map, span_override)),
        MirStmt::Assert {
            condition,
            message,
            span,
        } => MirStmt::Assert {
            condition: remap_expr(condition, map, span_override),
            message: message.as_ref().map(|m| remap_expr(m, map, span_override)),
            span: span_override.unwrap_or(*span),
        },
        MirStmt::While {
            condition,
            body,
            span,
        } => MirStmt::While {
            condition: remap_expr(condition, map, span_override),
            body: remap_block(body, map, span_override),
            span: span_override.unwrap_or(*span),
        },
        MirStmt::For {
            pattern,
            plan,
            body,
            span,
        } => MirStmt::For {
            pattern: pattern.clone(),
            plan: remap_iteration_plan(plan, map, span_override),
            body: remap_block(body, map, span_override),
            span: span_override.unwrap_or(*span),
        },
        MirStmt::Defer { body, span } => MirStmt::Defer {
            body: remap_expr(body, map, span_override),
            span: span_override.unwrap_or(*span),
        },
        MirStmt::Const(c) => MirStmt::Const(c.clone()),
    }
}

fn remap_expr(
    expr: &MirExpr,
    map: &HashMap<usize, LocalId>,
    span_override: Option<ByteSpan>,
) -> MirExpr {
    let span = span_override.unwrap_or(expr.span);
    let kind = match &expr.kind {
        MirExprKind::Local(id) => MirExprKind::Local(map.get(&id.0).copied().unwrap_or(*id)),
        MirExprKind::Unary { op, operand } => MirExprKind::Unary {
            op: *op,
            operand: Box::new(remap_expr(operand, map, span_override)),
        },
        MirExprKind::Binary {
            op,
            left,
            right,
            value_eq_plan,
            value_eq_requirement,
        } => MirExprKind::Binary {
            op: *op,
            left: Box::new(remap_expr(left, map, span_override)),
            right: Box::new(remap_expr(right, map, span_override)),
            value_eq_plan: value_eq_plan.clone(),
            value_eq_requirement: value_eq_requirement.clone(),
        },
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => MirExprKind::If {
            condition: Box::new(remap_expr(condition, map, span_override)),
            then_branch: remap_block(then_branch, map, span_override),
            else_branch: else_branch
                .as_deref()
                .map(|e| Box::new(remap_expr(e, map, span_override))),
        },
        MirExprKind::Block(b) => MirExprKind::Block(remap_block(b, map, span_override)),
        MirExprKind::AsyncBlock(b) => MirExprKind::AsyncBlock(remap_block(b, map, span_override)),
        MirExprKind::StructLit {
            struct_id,
            enum_variant,
            fields,
        } => MirExprKind::StructLit {
            struct_id: *struct_id,
            enum_variant: enum_variant.clone(),
            fields: fields
                .iter()
                .map(|f| MirStructLitField {
                    name: f.name.clone(),
                    value: remap_expr(&f.value, map, span_override),
                    span: span_override.unwrap_or(f.span),
                })
                .collect(),
        },
        MirExprKind::Field { base, field } => MirExprKind::Field {
            base: Box::new(remap_expr(base, map, span_override)),
            field: field.clone(),
        },
        MirExprKind::ListLit(es) => MirExprKind::ListLit(
            es.iter()
                .map(|e| remap_expr(e, map, span_override))
                .collect(),
        ),
        MirExprKind::TupleLit(es) => MirExprKind::TupleLit(
            es.iter()
                .map(|e| remap_expr(e, map, span_override))
                .collect(),
        ),
        MirExprKind::MapLit(entries) => MirExprKind::MapLit(
            entries
                .iter()
                .map(|e| MirMapEntry {
                    key: remap_expr(&e.key, map, span_override),
                    value: remap_expr(&e.value, map, span_override),
                    span: span_override.unwrap_or(e.span),
                })
                .collect(),
        ),
        MirExprKind::Index { base, index } => MirExprKind::Index {
            base: Box::new(remap_expr(base, map, span_override)),
            index: Box::new(remap_expr(index, map, span_override)),
        },
        MirExprKind::Call { callee, args } => {
            let new_callee = match callee {
                MirCallee::Method {
                    receiver,
                    method,
                    is_mut_self,
                } => MirCallee::Method {
                    receiver: Box::new(remap_expr(receiver, map, span_override)),
                    method: method.clone(),
                    is_mut_self: *is_mut_self,
                },
                MirCallee::Dynamic(inner) => {
                    MirCallee::Dynamic(Box::new(remap_expr(inner, map, span_override)))
                }
                MirCallee::BuiltinFloatUnary(op, receiver) => MirCallee::BuiltinFloatUnary(
                    *op,
                    Box::new(remap_expr(receiver, map, span_override)),
                ),
                MirCallee::BuiltinFloatMinMax { receiver, is_max } => {
                    MirCallee::BuiltinFloatMinMax {
                        receiver: Box::new(remap_expr(receiver, map, span_override)),
                        is_max: *is_max,
                    }
                }
                other @ (MirCallee::Function(_)
                | MirCallee::ImportedFunction { .. }
                | MirCallee::BuiltinCast(_)
                | MirCallee::BuiltinPrint { .. }
                | MirCallee::BuiltinOk
                | MirCallee::BuiltinErr
                | MirCallee::BuiltinSome) => other.clone(),
            };
            MirExprKind::Call {
                callee: new_callee,
                args: args
                    .iter()
                    .map(|a| MirCallArg {
                        expr: remap_expr(&a.expr, map, span_override),
                        pass_by_mut: a.pass_by_mut,
                        span: span_override.unwrap_or(a.span),
                    })
                    .collect(),
            }
        }
        MirExprKind::Try(inner) => {
            MirExprKind::Try(Box::new(remap_expr(inner, map, span_override)))
        }
        MirExprKind::Match { scrutinee, arms } => MirExprKind::Match {
            scrutinee: Box::new(remap_expr(scrutinee, map, span_override)),
            arms: arms
                .iter()
                .map(|a| MirMatchArm {
                    pattern: a.pattern.clone(),
                    guard: a.guard.as_ref().map(|g| remap_expr(g, map, span_override)),
                    body: remap_expr(&a.body, map, span_override),
                    span: span_override.unwrap_or(a.span),
                })
                .collect(),
        },
        other => other.clone(),
    };
    MirExpr {
        kind,
        ty: expr.ty.clone(),
        span,
    }
}

// ---------------------------------------------------------------------------------------------
// Single source of truth for `check` vs native backend kernel parity (`E4017`)
// ---------------------------------------------------------------------------------------------

/// Validates a `std.par.map` / `zip_map` / `reduce` call against the exact scalar subset lowered
/// by both native backends (`jit_par` and `native_par`).
pub fn validate_kernel_call(
    name: &str,
    args: &[MirCallArg],
    call_span: ByteSpan,
    rejections: &HashMap<ByteSpan, KernelFnRejection>,
    out: &mut Vec<KernelSupportError>,
) {
    let (expected_args, expected_params, kernel_idx) = match name {
        "map" => (2, 1, 1),
        "zip_map" | "reduce" => (3, 2, 2),
        _ => {
            out.push(KernelSupportError {
                span: call_span,
                what: format!("'std.par.{name}'"),
                label: "unsupported 'std.par' operation".to_string(),
                as_loop: false,
            });
            return;
        }
    };
    if args.len() != expected_args {
        out.push(KernelSupportError {
            span: call_span,
            what: format!("'std.par.{name}' with {} argument(s)", args.len()),
            label: format!("expected {expected_args} argument(s)"),
            as_loop: false,
        });
        return;
    }
    let kernel_arg = &args[kernel_idx].expr;
    if kernel_arg.ty.is_error() || matches!(kernel_arg.kind, MirExprKind::Error) {
        return;
    }
    let MirExprKind::Lambda { params, body } = &kernel_arg.kind else {
        if let Some(rej) = rejections.get(&kernel_arg.span) {
            match rej {
                KernelFnRejection::Unsafe(_) => {
                    // Already reported as `E5010` by `kernel_safety`.
                    return;
                }
                KernelFnRejection::Loop(reason) | KernelFnRejection::Unsupported(reason) => {
                    out.push(KernelSupportError {
                        span: kernel_arg.span,
                        what: format!("this 'std.par.{name}' kernel function ({reason})"),
                        label: reason.clone(),
                        as_loop: matches!(rej, KernelFnRejection::Loop(_)),
                    });
                    return;
                }
            }
        }
        out.push(KernelSupportError {
            span: kernel_arg.span,
            what: format!("non-inline kernel functions in 'std.par.{name}'"),
            label: "pass an inline scalar lambda or a pure scalar function".to_string(),
            as_loop: false,
        });
        return;
    };
    if params.len() != expected_params {
        out.push(KernelSupportError {
            span: kernel_arg.span,
            what: format!("'std.par.{name}' kernel with {} parameter(s)", params.len()),
            label: format!("expected {expected_params} parameter(s)"),
            as_loop: false,
        });
        return;
    }
    for p in params {
        if !p.ty.is_error() && !is_kernel_scalar(&p.ty) {
            out.push(KernelSupportError {
                span: p.span,
                what: format!(
                    "'std.par.{name}' kernel parameter '{}' of type '{}'",
                    p.name, p.ty
                ),
                label: format!("unsupported kernel scalar type '{}'", p.ty),
                as_loop: false,
            });
        }
    }
    if !body.ty.is_error() && !is_kernel_scalar(&body.ty) {
        out.push(KernelSupportError {
            span: body.span,
            what: format!("'std.par.{name}' kernel returning type '{}'", body.ty),
            label: format!("unsupported kernel return type '{}'", body.ty),
            as_loop: false,
        });
    }
    validate_kernel_expr(body, rejections, out);
    reject_impure_kernel(params, body, out);
}

/// Reports what a kernel can do neither inline nor as a loop: leave the closure with `return`, or
/// change a variable of the enclosing function.
fn reject_impure_kernel(
    params: &[HirLambdaParam],
    body: &MirExpr,
    out: &mut Vec<KernelSupportError>,
) {
    let mut found = Vec::new();
    let captured = captured_locals(params, body);
    let mut check_write = |target: &MirExpr, span: ByteSpan| {
        let mut root = target;
        while let MirExprKind::Field { base, .. } | MirExprKind::Index { base, .. } = &root.kind {
            root = base;
        }
        if matches!(root.kind, MirExprKind::Local(id) if captured.contains(&id.0)) {
            found.push((
                span,
                "changing a captured variable inside 'std.par' kernels",
                "a kernel cannot change a variable of the enclosing function",
            ));
        }
    };
    let block = expr_as_block(body.clone(), &body.ty, body.span);
    visit_block_exprs(&block, &mut |e| {
        if let MirExprKind::Call { args, .. } = &e.kind {
            for arg in args.iter().filter(|arg| arg.pass_by_mut) {
                check_write(&arg.expr, arg.span);
            }
        }
    });
    let mut returns = Vec::new();
    visit_block_stmts(&block, &mut |stmt| match stmt {
        MirStmt::Assign { target, span, .. } => check_write(target, *span),
        MirStmt::Return { span, .. } => returns.push((
            *span,
            "'return' inside 'std.par' kernels",
            "'return' is not supported directly in 'std.par' closures",
        )),
        _ => {}
    });
    found.extend(returns);
    for (span, what, label) in found {
        out.retain(|error| error.span != span);
        out.push(KernelSupportError {
            span,
            what: what.to_string(),
            label: label.to_string(),
            as_loop: false,
        });
    }
}

fn first_kernel_support_error(
    expr: &MirExpr,
    rejections: &HashMap<ByteSpan, KernelFnRejection>,
) -> Option<KernelSupportError> {
    let mut errors = Vec::new();
    validate_kernel_expr(expr, rejections, &mut errors);
    errors.into_iter().next()
}

fn validate_kernel_block(
    block: &MirBlock,
    needs_value: bool,
    rejections: &HashMap<ByteSpan, KernelFnRejection>,
    out: &mut Vec<KernelSupportError>,
) {
    for stmt in &block.stmts {
        match stmt {
            MirStmt::Let { value, .. } | MirStmt::Expr(value) => {
                validate_kernel_expr(value, rejections, out);
            }
            MirStmt::Const(_) => {}
            MirStmt::Assign { span, .. } => out.push(KernelSupportError {
                span: *span,
                what: "mutable variable assignment inside 'std.par' kernels".to_string(),
                label: "mutable assignment is not supported in 'std.par' kernels".to_string(),
                as_loop: true,
            }),
            MirStmt::While { span, .. } => out.push(KernelSupportError {
                span: *span,
                what: "'while' loops inside 'std.par' kernels".to_string(),
                label: "loops are not supported in 'std.par' kernels".to_string(),
                as_loop: true,
            }),
            MirStmt::For { span, .. } => out.push(KernelSupportError {
                span: *span,
                what: "'for' loops inside 'std.par' kernels".to_string(),
                label: "loops are not supported in 'std.par' kernels".to_string(),
                as_loop: true,
            }),
            MirStmt::Assert { span, .. } => out.push(KernelSupportError {
                span: *span,
                what: "'assert' statements inside 'std.par' kernels".to_string(),
                label: "'assert' is not supported in 'std.par' kernels".to_string(),
                as_loop: true,
            }),
            MirStmt::Defer { span, .. } => out.push(KernelSupportError {
                span: *span,
                what: "'defer' statements inside 'std.par' kernels".to_string(),
                label: "'defer' is not supported in 'std.par' kernels".to_string(),
                as_loop: false,
            }),
            MirStmt::Return { span, .. } => out.push(KernelSupportError {
                span: *span,
                what: "'return' inside 'std.par' kernels".to_string(),
                label: "'return' is not supported directly in 'std.par' closures".to_string(),
                as_loop: false,
            }),
        }
    }
    if let Some(tail) = &block.tail_expr {
        validate_kernel_expr(tail, rejections, out);
    } else if needs_value && !block.ty.is_error() {
        out.push(KernelSupportError {
            span: block.span,
            what: "a 'std.par' kernel block without a value".to_string(),
            label: "kernel block must produce a scalar value".to_string(),
            as_loop: false,
        });
    }
}

fn validate_kernel_expr(
    expr: &MirExpr,
    rejections: &HashMap<ByteSpan, KernelFnRejection>,
    out: &mut Vec<KernelSupportError>,
) {
    if expr.ty.is_error() || matches!(expr.kind, MirExprKind::Error) {
        return;
    }
    match &expr.kind {
        MirExprKind::IntLit(_)
        | MirExprKind::FloatLit(_)
        | MirExprKind::BoolLit(_)
        | MirExprKind::Local(_)
        | MirExprKind::ConstRef { .. } => {
            if !is_kernel_scalar(&expr.ty) {
                out.push(KernelSupportError {
                    span: expr.span,
                    what: format!(
                        "non-scalar value of type '{}' inside 'std.par' kernels",
                        expr.ty
                    ),
                    label: format!("unsupported kernel scalar type '{}'", expr.ty),
                    as_loop: false,
                });
            }
        }
        MirExprKind::Unary { op, operand } => match op {
            UnaryOp::Neg if operand.ty.is_int() || operand.ty.is_float() => {
                validate_kernel_expr(operand, rejections, out);
            }
            UnaryOp::Not if operand.ty == Ty::Bool => {
                validate_kernel_expr(operand, rejections, out);
            }
            UnaryOp::BitNot if operand.ty.is_int() => {
                validate_kernel_expr(operand, rejections, out);
            }
            _ => out.push(KernelSupportError {
                span: expr.span,
                what: format!("unary operator '{op:?}' inside 'std.par' kernels"),
                label: "unsupported unary operator in 'std.par' kernel".to_string(),
                as_loop: true,
            }),
        },
        MirExprKind::Binary {
            op, left, right, ..
        } => {
            let supported = if matches!(op, BinaryOp::And | BinaryOp::Or) {
                left.ty == Ty::Bool && right.ty == Ty::Bool
            } else if left.ty.is_float() {
                matches!(
                    op,
                    BinaryOp::Add
                        | BinaryOp::Sub
                        | BinaryOp::Mul
                        | BinaryOp::Div
                        | BinaryOp::Eq
                        | BinaryOp::Ne
                        | BinaryOp::Lt
                        | BinaryOp::Le
                        | BinaryOp::Gt
                        | BinaryOp::Ge
                )
            } else if left.ty.is_int() {
                matches!(
                    op,
                    BinaryOp::Add
                        | BinaryOp::Sub
                        | BinaryOp::Mul
                        | BinaryOp::Div
                        | BinaryOp::Mod
                        | BinaryOp::BitAnd
                        | BinaryOp::BitOr
                        | BinaryOp::BitXor
                        | BinaryOp::Shl
                        | BinaryOp::Shr
                        | BinaryOp::Eq
                        | BinaryOp::Ne
                        | BinaryOp::Lt
                        | BinaryOp::Le
                        | BinaryOp::Gt
                        | BinaryOp::Ge
                )
            } else if left.ty == Ty::Bool {
                matches!(op, BinaryOp::Eq | BinaryOp::Ne)
            } else {
                false
            };
            if !supported {
                out.push(KernelSupportError {
                    span: expr.span,
                    what: format!(
                        "binary operator '{op:?}' on '{}' inside 'std.par' kernels",
                        left.ty
                    ),
                    label: "unsupported operator in 'std.par' kernel".to_string(),
                    as_loop: true,
                });
                return;
            }
            validate_kernel_expr(left, rejections, out);
            validate_kernel_expr(right, rejections, out);
        }
        MirExprKind::Call { callee, args } => match callee {
            MirCallee::BuiltinCast(target_ty)
                if args.len() == 1 && (target_ty.is_int() || target_ty.is_float()) =>
            {
                validate_kernel_expr(&args[0].expr, rejections, out);
            }
            MirCallee::BuiltinFloatUnary(_, receiver) if args.is_empty() => {
                validate_kernel_expr(receiver, rejections, out);
            }
            MirCallee::BuiltinFloatMinMax { receiver, .. } if args.len() == 1 => {
                validate_kernel_expr(receiver, rejections, out);
                validate_kernel_expr(&args[0].expr, rejections, out);
            }
            MirCallee::Method {
                receiver, method, ..
            } if method == "$numeric_clamp"
                && args.len() == 2
                && (expr.ty.is_int() || expr.ty.is_float()) =>
            {
                validate_kernel_expr(receiver, rejections, out);
                validate_kernel_expr(&args[0].expr, rejections, out);
                validate_kernel_expr(&args[1].expr, rejections, out);
            }
            MirCallee::Function(_) | MirCallee::ImportedFunction { .. } => {
                if let Some(rej) = rejections.get(&expr.span) {
                    match rej {
                        KernelFnRejection::Unsafe(_) => {}
                        KernelFnRejection::Loop(reason)
                        | KernelFnRejection::Unsupported(reason) => out.push(KernelSupportError {
                            span: expr.span,
                            what: format!("this call inside 'std.par' kernels ({reason})"),
                            label: reason.clone(),
                            as_loop: matches!(rej, KernelFnRejection::Loop(_)),
                        }),
                    }
                } else {
                    out.push(KernelSupportError {
                        span: expr.span,
                        what: "this function call inside 'std.par' kernels".to_string(),
                        label: "unsupported function call in 'std.par' kernel".to_string(),
                        as_loop: false,
                    });
                }
            }
            MirCallee::Method { method, .. } => out.push(KernelSupportError {
                span: expr.span,
                what: format!("method '.{method}' inside 'std.par' kernels"),
                label: format!("method '.{method}' is not supported in 'std.par' kernels"),
                as_loop: true,
            }),
            _ => out.push(KernelSupportError {
                span: expr.span,
                what: "this call inside 'std.par' kernels".to_string(),
                label: "unsupported call in 'std.par' kernel".to_string(),
                as_loop: false,
            }),
        },
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            validate_kernel_expr(condition, rejections, out);
            let needs_value = else_branch.is_some() && expr.ty != Ty::Unit;
            validate_kernel_block(then_branch, needs_value, rejections, out);
            if let Some(eb) = else_branch {
                validate_kernel_expr(eb, rejections, out);
            } else if expr.ty != Ty::Unit {
                out.push(KernelSupportError {
                    span: expr.span,
                    what: "an 'if' expression without 'else' inside 'std.par' kernels".to_string(),
                    label: "add an 'else' branch".to_string(),
                    as_loop: false,
                });
            }
        }
        MirExprKind::Block(block) => {
            validate_kernel_block(block, expr.ty != Ty::Unit, rejections, out);
        }
        MirExprKind::Match { .. } => out.push(KernelSupportError {
            span: expr.span,
            what: "'match' expressions inside 'std.par' kernels".to_string(),
            label: "'match' is not supported in 'std.par' kernels".to_string(),
            as_loop: true,
        }),
        _ => out.push(KernelSupportError {
            span: expr.span,
            what: "this expression inside 'std.par' kernels".to_string(),
            label: "unsupported expression in 'std.par' kernel".to_string(),
            as_loop: false,
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// Fast HIR check for incremental MCP/LSP dependency lookup
// ---------------------------------------------------------------------------------------------

/// Returns true if `program` contains any `std.par.map`/`zip_map`/`reduce` call.
pub fn hir_uses_std_par(program: &HirProgram) -> bool {
    if program
        .imports
        .iter()
        .any(|u| u.path.len() == 2 && u.path[0] == "std" && u.path[1] == "par")
    {
        return true;
    }
    program
        .functions
        .iter()
        .any(|f| hir_block_uses_par(&f.body))
        || program
            .impls
            .iter()
            .flat_map(|imp| &imp.methods)
            .any(|m| hir_block_uses_par(&m.body))
        || program.tests.iter().any(|t| hir_block_uses_par(&t.body))
}

fn hir_block_uses_par(block: &HirBlock) -> bool {
    block.stmts.iter().any(hir_stmt_uses_par)
        || block.tail_expr.as_deref().is_some_and(hir_expr_uses_par)
}

fn hir_stmt_uses_par(stmt: &HirStmt) -> bool {
    match stmt {
        HirStmt::Let { value, .. } | HirStmt::Expr(value) | HirStmt::Defer { body: value, .. } => {
            hir_expr_uses_par(value)
        }
        HirStmt::Assign { target, value, .. } => {
            hir_expr_uses_par(target) || hir_expr_uses_par(value)
        }
        HirStmt::Return { value, .. } => value.as_ref().is_some_and(hir_expr_uses_par),
        HirStmt::Assert {
            condition, message, ..
        } => hir_expr_uses_par(condition) || message.as_ref().is_some_and(hir_expr_uses_par),
        HirStmt::While {
            condition, body, ..
        } => hir_expr_uses_par(condition) || hir_block_uses_par(body),
        HirStmt::For { plan, body, .. } => {
            let src = match &plan.source {
                HirIterationSource::Expression(e) => hir_expr_uses_par(e),
                HirIterationSource::Range(r) => {
                    hir_expr_uses_par(&r.start)
                        || hir_expr_uses_par(&r.end)
                        || r.step.as_ref().is_some_and(hir_expr_uses_par)
                }
            };
            src || hir_block_uses_par(body)
        }
        HirStmt::Const(_) => false,
    }
}

fn hir_expr_uses_par(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::Call { callee, args } => {
            if let HirCallee::ImportedFunction { module, name, .. } = callee
                && kernel_arg_index(module, name).is_some()
            {
                return true;
            }
            let recv = match callee {
                HirCallee::Method { receiver, .. }
                | HirCallee::BuiltinClamp(receiver)
                | HirCallee::BuiltinFloatUnary(_, receiver)
                | HirCallee::BuiltinFloatMinMax { receiver, .. }
                | HirCallee::Dynamic(receiver) => hir_expr_uses_par(receiver),
                _ => false,
            };
            recv || args.iter().any(hir_expr_uses_par)
        }
        HirExprKind::Unary { operand, .. }
        | HirExprKind::Try(operand)
        | HirExprKind::Old { inner: operand, .. }
        | HirExprKind::Field { base: operand, .. }
        | HirExprKind::Lambda { body: operand, .. } => hir_expr_uses_par(operand),
        HirExprKind::Binary { left, right, .. }
        | HirExprKind::Index {
            base: left,
            index: right,
        } => hir_expr_uses_par(left) || hir_expr_uses_par(right),
        HirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            hir_expr_uses_par(condition)
                || hir_block_uses_par(then_branch)
                || else_branch.as_deref().is_some_and(hir_expr_uses_par)
        }
        HirExprKind::Block(b) | HirExprKind::AsyncBlock(b) => hir_block_uses_par(b),
        HirExprKind::Match { scrutinee, arms } => {
            hir_expr_uses_par(scrutinee)
                || arms.iter().any(|a| {
                    a.guard.as_ref().is_some_and(hir_expr_uses_par) || hir_expr_uses_par(&a.body)
                })
        }
        HirExprKind::ListLit(es) | HirExprKind::TupleLit(es) => es.iter().any(hir_expr_uses_par),
        HirExprKind::StructLit { fields, .. } => fields.iter().any(|f| hir_expr_uses_par(&f.value)),
        HirExprKind::MapLit(entries) => entries
            .iter()
            .any(|e| hir_expr_uses_par(&e.key) || hir_expr_uses_par(&e.value)),
        HirExprKind::StringInterp(parts) => parts.iter().any(|p| match p {
            HirStringPart::Expr { expr, .. } => hir_expr_uses_par(expr),
            HirStringPart::Literal(_) => false,
        }),
        _ => false,
    }
}
