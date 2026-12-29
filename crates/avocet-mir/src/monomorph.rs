//! Generic Monomorphization Pipeline (Week 21).
//!
//! Specializes every call to a generic function (`!sig.generic_params.is_empty()`)
//! into a concrete monomorphized `MirFn` with concrete parameter/return/local types
//! (e.g., `identity<i64>` -> `identity__i64`, `identity<f64>` -> `identity__f64`,
//! `render_item<Temperature>` -> `render_item__Temperature`), recursively specializing
//! transitive generic calls so Cranelift emits zero-overhead native code for each type.
//!
//! [`crate::lower_and_check`] runs this before Perceus and rebuilds every CFG body, so each
//! specialization gets ownership instructions for its concrete types.

use std::collections::HashMap;

use avocet_diag::ByteSpan;

use crate::contracts::MirContract;
use crate::cross_module::{InstanceRoot, RootTemplate};
use crate::invariants::{GenericRecords, InvariantFns, type_args};
use crate::mir::{
    MirBlock, MirCallArg, MirCallee, MirExpr, MirExprKind, MirFn, MirImplFn, MirIterationSource,
    MirProgram, MirStmt, MirStringPart,
};
use avocet_hir::{
    FnId, HirEnum, HirPattern, HirPatternKind, HirStruct, Ty, ValueEqInstantiationError,
    ValueEqPlan, invariant_fn,
};

/// Monomorphizes all reachable generic function instantiations in `program`, returning
/// a self-contained [`MirProgram`] where every concrete call targets a concrete `FnId`.
/// A program that is already monomorphized comes back unchanged.
pub fn monomorphize_program(program: &MirProgram) -> MirProgram {
    monomorphize_with_roots(program, &[]).0
}

/// How deep a type argument may be nested, and how many types it may consist of. A program can
/// only exceed this with a generic function that reaches itself with an ever larger type, such
/// as `f<[T]>` in `f<T>`, which needs endless instances.
const MAX_TYPE_ARG_DEPTH: usize = 64;
const MAX_TYPE_ARG_NODES: usize = 1024;

/// A call whose type arguments exceed the limits (`E4031`).
#[derive(Clone, Debug)]
pub(crate) struct EndlessInstances {
    pub(crate) function: String,
    pub(crate) span: ByteSpan,
}

/// Whether one of the type arguments exceeds the limits.
pub(crate) fn exceeds_limits(type_args: &[Ty]) -> bool {
    /// Counts the types in `ty`, and stops at the first limit.
    fn count(ty: &Ty, depth: usize, nodes: &mut usize) -> bool {
        *nodes += 1;
        if depth > MAX_TYPE_ARG_DEPTH || *nodes > MAX_TYPE_ARG_NODES {
            return true;
        }
        let mut inner = |ty: &Ty| count(ty, depth + 1, nodes);
        match ty {
            Ty::Named { args: tys, .. } | Ty::Tuple(tys) => tys.iter().any(inner),
            Ty::List(ty) | Ty::Optional(ty) | Ty::Mut(ty) => inner(ty),
            Ty::Result { ok: a, err: b } | Ty::Map { key: a, value: b } => inner(a) || inner(b),
            Ty::Fn { params, ret } => params.iter().any(&mut inner) || inner(ret),
            _ => false,
        }
    }
    type_args.iter().any(|ty| count(ty, 1, &mut 0))
}

/// [`monomorphize_program`], also instantiating each root as a public function or method under
/// its name, for other modules to call (Week 85). It stops at the first call that needs endless
/// instances, which it returns; the program is incomplete then.
pub(crate) fn monomorphize_with_roots(
    program: &MirProgram,
    roots: &[InstanceRoot],
) -> (MirProgram, Option<EndlessInstances>) {
    let mut out = program.clone();
    let mut equality_structs = program.structs.clone();
    equality_structs.extend(program.imported_structs.iter().cloned());
    let mut equality_enums = program.enums.clone();
    equality_enums.extend(program.imported_enums.iter().cloned());
    let mut st = Mono {
        templates: &program.functions,
        impl_fns: &program.impl_fns,
        method_templates: &program.impls,
        equality_structs: &equality_structs,
        equality_enums: &equality_enums,
        functions: std::mem::take(&mut out.functions),
        impls: std::mem::take(&mut out.impls),
        cache: HashMap::new(),
        method_cache: HashMap::new(),
        concrete_impls: HashMap::new(),
        worklist: Vec::new(),
        value_eq_errors: Vec::new(),
        endless: None,
        records: GenericRecords::new(program.imported_structs.iter().chain(&program.structs)),
        invariant_fns: std::mem::take(&mut out.invariant_fns),
    };

    for root in roots {
        let (concrete_args, name) = (&root.type_args, &root.name);
        let fn_id = match root.template {
            RootTemplate::Method { imp, meth } => {
                st.method_instance(imp, meth, concrete_args, Some(name));
                continue;
            }
            RootTemplate::Function(fn_id) => fn_id,
        };
        let Some(tmpl) = st.templates.get(fn_id.0) else {
            continue;
        };
        let key = (fn_id, concrete_args.clone());
        if st.cache.contains_key(&key) {
            continue;
        }
        let subst: HashMap<String, Ty> = tmpl
            .sig
            .generic_params
            .iter()
            .cloned()
            .zip(concrete_args.iter().cloned())
            .collect();
        let new_id = FnId(st.functions.len());
        let mut spec = instantiate_fn(tmpl, new_id, concrete_args, &subst);
        let mut contracts = std::mem::take(&mut spec.contracts);
        spec.sig.name = name.clone();
        spec.sig.is_pub = true;
        spec.cfg.name = name.clone();
        st.functions.push(spec);
        st.cache.insert(key, new_id);
        st.worklist.push(Work::Function(new_id.0));
        st.instantiate_clauses(&mut contracts, concrete_args);
        st.functions[new_id.0].contracts = contracts;
    }

    // Rewrite calls in all non-generic functions, impl methods, and inline tests.
    for idx in 0..st.functions.len() {
        if st.functions[idx].sig.generic_params.is_empty() {
            st.rewrite_function(idx);
        }
    }
    // The methods of a generic impl are templates too: `method_instance` specializes them.
    for imp in 0..st.impls.len() {
        if !st.impls[imp].generic_params.is_empty() {
            continue;
        }
        for meth in 0..st.impls[imp].methods.len() {
            if st.impls[imp].methods[meth].sig.generic_params.is_empty() {
                st.rewrite_method(imp, meth);
            }
        }
    }
    for t in &mut out.tests {
        rewrite_block(&mut t.body, &mut st);
    }

    // Drain worklist to monomorphize transitive generic calls inside specialized bodies.
    while st.endless.is_none()
        && let Some(work) = st.worklist.pop()
    {
        match work {
            Work::Function(idx) => st.rewrite_function(idx),
            Work::Method(imp, meth) => st.rewrite_method(imp, meth),
        }
    }

    out.functions = st.functions;
    out.impls = st.impls;
    out.value_eq_errors = st.value_eq_errors;
    out.invariant_fns = st.invariant_fns;
    (out, st.endless)
}

/// A body that still has generic calls to rewrite.
enum Work {
    Function(usize),
    Method(usize, usize),
}

/// Monomorphization state: the templates, the program's functions and impls as they grow, and
/// the specializations made so far.
struct Mono<'a> {
    templates: &'a [MirFn],
    impl_fns: &'a [MirImplFn],
    method_templates: &'a [crate::mir::MirImpl],
    equality_structs: &'a [HirStruct],
    equality_enums: &'a [HirEnum],
    functions: Vec<MirFn>,
    impls: Vec<crate::mir::MirImpl>,
    cache: HashMap<(FnId, Vec<Ty>), FnId>,
    /// `(impl, method template, type arguments)` to the specialized method's name.
    method_cache: HashMap<(usize, usize, Vec<Ty>), String>,
    /// `(generic impl, its type arguments)` to the concrete impl holding its specializations.
    concrete_impls: HashMap<(usize, Vec<Ty>), usize>,
    worklist: Vec<Work>,
    value_eq_errors: Vec<ValueEqInstantiationError>,
    endless: Option<EndlessInstances>,
    records: GenericRecords<'a>,
    invariant_fns: InvariantFns,
}

impl Mono<'_> {
    /// Whether a call of `function` with these type arguments gets an instance. No call does
    /// after the first one that exceeds the limits.
    fn accepts(&mut self, function: &str, type_args: &[Ty], span: ByteSpan) -> bool {
        if self.endless.is_none() && exceeds_limits(type_args) {
            self.endless = Some(EndlessInstances {
                function: crate::source_method_name(function).to_string(),
                span,
            });
        }
        self.endless.is_none()
    }

    /// Specializes the functions of this module's invariants for the generic records in `ty`.
    fn instantiate_invariants(&mut self, ty: &Ty) {
        for (record, def) in self.records.find(ty) {
            let key = record.to_string();
            // Another module specializes those of its records.
            if def.name.contains('.') || self.invariant_fns.contains_key(&key) {
                continue;
            }
            let mut names = Vec::with_capacity(def.invariants.len());
            for index in 0..def.invariants.len() {
                let name = invariant_fn(&def.name, index);
                let template = self.templates.iter().find(|f| f.sig.name == name);
                names.push(match template {
                    Some(f) if !f.sig.generic_params.is_empty() => {
                        let params = &f.sig.generic_params;
                        let args = type_args(def, &record, params);
                        let subst = params.iter().cloned().zip(args.iter().cloned()).collect();
                        let id = self.function_instance(f.sig.id, &args, &subst);
                        self.functions[id.0].sig.name.clone()
                    }
                    _ => name,
                });
            }
            self.invariant_fns.insert(key, names);
        }
    }

    fn rewrite_function(&mut self, idx: usize) {
        let mut body = self.functions[idx].body.clone();
        rewrite_block(&mut body, self);
        self.functions[idx].body = body;
    }

    fn rewrite_method(&mut self, imp: usize, meth: usize) {
        let mut body = self.impls[imp].methods[meth].body.clone();
        rewrite_block(&mut body, self);
        self.impls[imp].methods[meth].body = body;
    }

    /// Specializes function template `fn_id` for `concrete_args`, which `subst` maps its type
    /// parameters to.
    fn function_instance(
        &mut self,
        fn_id: FnId,
        concrete_args: &[Ty],
        subst: &HashMap<String, Ty>,
    ) -> FnId {
        let key = (fn_id, concrete_args.to_vec());
        if let Some(&existing) = self.cache.get(&key) {
            return existing;
        }
        let new_id = FnId(self.functions.len());
        let mut spec = instantiate_fn(&self.templates[fn_id.0], new_id, concrete_args, subst);
        let mut contracts = std::mem::take(&mut spec.contracts);
        self.functions.push(spec);
        self.cache.insert(key, new_id);
        self.worklist.push(Work::Function(new_id.0));
        self.instantiate_clauses(&mut contracts, concrete_args);
        self.functions[new_id.0].contracts = contracts;
        new_id
    }

    /// Points the contracts of a specialization at the clause functions for the same type
    /// arguments: these have the type parameters of the function that declares the clause.
    fn instantiate_clauses(&mut self, contracts: &mut [MirContract], concrete_args: &[Ty]) {
        for part in contracts.iter_mut().flat_map(MirContract::functions_mut) {
            let generics = &self.templates[part.id.0].sig.generic_params;
            let subst = generics
                .iter()
                .cloned()
                .zip(concrete_args.iter().cloned())
                .collect();
            part.id = self.function_instance(part.id, concrete_args, &subst);
        }
    }

    /// The method template `method` of the impl for `receiver`'s type that needs specializing:
    /// a method with its own type parameters, or any method of a generic impl.
    fn method_template(&self, receiver: &Ty, method: &str) -> Option<(usize, usize)> {
        let ty_name = receiver.named_type_name()?;
        self.method_templates
            .iter()
            .enumerate()
            .find_map(|(i, imp)| {
                if imp.target_type.named_type_name() != Some(ty_name) {
                    return None;
                }
                let j = imp.methods.iter().position(|m| {
                    m.sig.name == method
                        && (!m.sig.generic_params.is_empty() || !imp.generic_params.is_empty())
                })?;
                Some((i, j))
            })
    }

    /// The function that implements `method` for `receiver`'s type, if one does.
    fn impl_fn(&self, receiver: &Ty, method: &str) -> Option<MirCallee> {
        let f = self.impl_fns.iter().find(|f| {
            f.method == method
                && Ty::match_target(&f.target_type, &f.generic_params, receiver).is_some()
        })?;
        if let Some(module) = &f.module {
            return Some(MirCallee::ImportedFunction {
                module: module.clone(),
                name: f.function.clone(),
            });
        }
        let function = self.templates.iter().find(|t| t.sig.name == f.function)?;
        Some(MirCallee::Function(function.sig.id))
    }

    /// The type parameters of method template `(imp, meth)`: its impl's, then its own.
    fn method_params(&self, imp: usize, meth: usize) -> Vec<String> {
        let block = &self.method_templates[imp];
        block
            .generic_params
            .iter()
            .chain(&block.methods[meth].sig.generic_params)
            .cloned()
            .collect()
    }

    /// Specializes method template `(imp, meth)` for `concrete_args` (see [`Self::method_params`]),
    /// named `name` or by the usual mangling, and returns the specialization's name. A generic
    /// impl's specializations go to a concrete impl for its type arguments.
    fn method_instance(
        &mut self,
        imp: usize,
        meth: usize,
        concrete_args: &[Ty],
        name: Option<&String>,
    ) -> String {
        let key = (imp, meth, concrete_args.to_vec());
        if let Some(existing) = self.method_cache.get(&key) {
            return existing.clone();
        }
        let block = &self.method_templates[imp];
        let tmpl = &block.methods[meth];
        let subst: HashMap<String, Ty> = self
            .method_params(imp, meth)
            .into_iter()
            .zip(concrete_args.iter().cloned())
            .collect();
        let mut spec = instantiate_fn(tmpl, tmpl.sig.id, concrete_args, &subst);
        if let Some(name) = name {
            spec.sig.name = name.clone();
            spec.sig.is_pub = true;
        }
        // Method lookup uses the signature name within the receiver's impl, while the CFG
        // body lives in a module-wide symbol namespace shared by all implementations.
        spec.cfg.name = format!("{}.{}", subst_ty(&block.target_type, &subst), spec.sig.name);
        let spec_name = spec.sig.name.clone();
        let mut contracts = std::mem::take(&mut spec.contracts);
        self.instantiate_clauses(&mut contracts, concrete_args);
        spec.contracts = contracts;
        let target = if block.generic_params.is_empty() {
            imp
        } else {
            let impl_args = concrete_args[..block.generic_params.len()].to_vec();
            match self.concrete_impls.get(&(imp, impl_args.clone())) {
                Some(&existing) => existing,
                None => {
                    // Trait dispatch keeps using the generic impl; the copy only serves calls.
                    let concrete = crate::mir::MirImpl {
                        generic_params: Vec::new(),
                        trait_id: None,
                        trait_name: None,
                        target_type: subst_ty(&block.target_type, &subst),
                        methods: Vec::new(),
                        span: block.span,
                    };
                    self.impls.push(concrete);
                    let idx = self.impls.len() - 1;
                    self.concrete_impls.insert((imp, impl_args), idx);
                    idx
                }
            }
        };
        self.impls[target].methods.push(spec);
        let idx = self.impls[target].methods.len() - 1;
        self.method_cache.insert(key, spec_name.clone());
        self.worklist.push(Work::Method(target, idx));
        spec_name
    }
}

fn rewrite_block(block: &mut MirBlock, st: &mut Mono<'_>) {
    for stmt in &mut block.stmts {
        rewrite_stmt(stmt, st);
    }
    if let Some(tail) = &mut block.tail_expr {
        rewrite_expr(tail, st);
    }
}

fn rewrite_stmt(stmt: &mut MirStmt, st: &mut Mono<'_>) {
    match stmt {
        MirStmt::Let { value, .. } | MirStmt::Defer { body: value, .. } | MirStmt::Expr(value) => {
            rewrite_expr(value, st);
        }
        MirStmt::Assign { target, value, .. } => {
            rewrite_expr(target, st);
            rewrite_expr(value, st);
        }
        MirStmt::Return { value: Some(v), .. } => {
            rewrite_expr(v, st);
        }
        MirStmt::Assert {
            condition, message, ..
        } => {
            rewrite_expr(condition, st);
            if let Some(m) = message {
                rewrite_expr(m, st);
            }
        }
        MirStmt::While {
            condition, body, ..
        } => {
            rewrite_expr(condition, st);
            rewrite_block(body, st);
        }
        MirStmt::For { plan, body, .. } => {
            plan.visit_exprs_mut(|expr| rewrite_expr(expr, st));
            rewrite_block(body, st);
        }
        MirStmt::Const(_) | MirStmt::Return { value: None, .. } => {}
    }
}

fn rewrite_expr(expr: &mut MirExpr, st: &mut Mono<'_>) {
    let call_ret_ty = expr.ty.clone();
    st.instantiate_invariants(&call_ret_ty);
    match &mut expr.kind {
        MirExprKind::Call { callee, args } => {
            for a in args.iter_mut() {
                rewrite_expr(&mut a.expr, st);
            }
            if let MirCallee::Method {
                receiver,
                method,
                is_mut_self,
            } = callee
            {
                rewrite_expr(receiver, st);
                if let Some(function) = st.impl_fn(&receiver.ty, method) {
                    args.insert(
                        0,
                        MirCallArg {
                            span: receiver.span,
                            pass_by_mut: *is_mut_self,
                            expr: receiver.as_ref().clone(),
                        },
                    );
                    *callee = function;
                }
            }
            match callee {
                MirCallee::Method {
                    receiver, method, ..
                } => {
                    if let Some((imp, meth)) = st.method_template(&receiver.ty, method) {
                        let block = &st.method_templates[imp];
                        let mut subst =
                            infer_method_subst(&block.methods[meth], args, &call_ret_ty);
                        unify_param_ty(
                            &block.target_type,
                            &receiver.ty,
                            &block.generic_params,
                            &mut subst,
                        );
                        let concrete_args: Vec<Ty> = st
                            .method_params(imp, meth)
                            .iter()
                            .map(|gp| {
                                subst.get(gp).cloned().unwrap_or(Ty::Named {
                                    name: gp.clone(),
                                    args: Vec::new(),
                                })
                            })
                            .collect();
                        if st.accepts(method, &concrete_args, expr.span) {
                            *method = st.method_instance(imp, meth, &concrete_args, None);
                        }
                    }
                }
                MirCallee::Dynamic(inner) => {
                    rewrite_expr(inner, st);
                }
                MirCallee::Function(fn_id) => {
                    if let Some(tmpl) = st.templates.get(fn_id.0)
                        && !tmpl.sig.generic_params.is_empty()
                    {
                        let subst = infer_call_subst(tmpl, args, &call_ret_ty);
                        let concrete_args: Vec<Ty> = tmpl
                            .sig
                            .generic_params
                            .iter()
                            .map(|gp| {
                                subst.get(gp).cloned().unwrap_or(Ty::Named {
                                    name: gp.clone(),
                                    args: Vec::new(),
                                })
                            })
                            .collect();
                        if st.accepts(&tmpl.sig.name, &concrete_args, expr.span) {
                            *fn_id = st.function_instance(*fn_id, &concrete_args, &subst);
                        }
                    }
                }
                _ => {}
            }
        }
        MirExprKind::StringInterp(parts) => {
            for p in parts {
                if let MirStringPart::Expr { expr: inner, .. } = p {
                    rewrite_expr(inner, st);
                }
            }
        }
        MirExprKind::ListLit(elems) | MirExprKind::TupleLit(elems) => {
            for e in elems {
                rewrite_expr(e, st);
            }
        }
        MirExprKind::MapLit(entries) => {
            for e in entries {
                rewrite_expr(&mut e.key, st);
                rewrite_expr(&mut e.value, st);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            for f in fields {
                rewrite_expr(&mut f.value, st);
            }
        }
        MirExprKind::Lambda { body, .. }
        | MirExprKind::Unary { operand: body, .. }
        | MirExprKind::Try(body)
        | MirExprKind::Old { inner: body, .. } => {
            rewrite_expr(body, st);
        }
        MirExprKind::Binary {
            left,
            right,
            value_eq_plan,
            value_eq_requirement,
            ..
        } => {
            rewrite_expr(left, st);
            rewrite_expr(right, st);
            if let Some(requirement) = value_eq_requirement
                .as_mut()
                .filter(|requirement| requirement.deferred)
            {
                requirement.deferred = false;
                match ValueEqPlan::build(
                    &requirement.operand_ty,
                    st.equality_structs,
                    st.equality_enums,
                )
                .and_then(|plan| {
                    plan.validate_current_lowering()?;
                    Ok(plan)
                }) {
                    Ok(plan) => *value_eq_plan = Some(plan),
                    Err(error) => st.value_eq_errors.push(ValueEqInstantiationError {
                        op: requirement.op,
                        span: requirement.span,
                        operand_ty: requirement.operand_ty.clone(),
                        error,
                    }),
                }
            }
        }
        MirExprKind::Field { base, .. } => {
            rewrite_expr(base, st);
        }
        MirExprKind::Index { base, index } => {
            rewrite_expr(base, st);
            rewrite_expr(index, st);
        }
        MirExprKind::Match { scrutinee, arms } => {
            rewrite_expr(scrutinee, st);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    rewrite_expr(g, st);
                }
                rewrite_expr(&mut a.body, st);
            }
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            rewrite_expr(condition, st);
            rewrite_block(then_branch, st);
            if let Some(eb) = else_branch {
                rewrite_expr(eb, st);
            }
        }
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => {
            rewrite_block(b, st);
        }
        _ => {}
    }
}

/// [`infer_call_subst`] for a method call, whose arguments follow the receiver.
fn infer_method_subst(
    tmpl: &MirFn,
    args: &[crate::mir::MirCallArg],
    call_ret_ty: &Ty,
) -> HashMap<String, Ty> {
    let mut subst = HashMap::new();
    let params = tmpl.sig.params.iter().filter(|p| !p.is_self);
    for (p, a) in params.zip(args.iter()) {
        unify_param_ty(&p.ty, &a.expr.ty, &tmpl.sig.generic_params, &mut subst);
    }
    unify_param_ty(
        &tmpl.sig.return_type,
        call_ret_ty,
        &tmpl.sig.generic_params,
        &mut subst,
    );
    subst
}

fn infer_call_subst(
    tmpl: &MirFn,
    args: &[crate::mir::MirCallArg],
    call_ret_ty: &Ty,
) -> HashMap<String, Ty> {
    let mut subst = HashMap::new();
    for (p, a) in tmpl.sig.params.iter().zip(args.iter()) {
        unify_param_ty(&p.ty, &a.expr.ty, &tmpl.sig.generic_params, &mut subst);
    }
    unify_param_ty(
        &tmpl.sig.return_type,
        call_ret_ty,
        &tmpl.sig.generic_params,
        &mut subst,
    );
    subst
}

pub(crate) fn unify_param_ty(
    pattern: &Ty,
    concrete: &Ty,
    gparams: &[String],
    subst: &mut HashMap<String, Ty>,
) {
    match pattern {
        Ty::Named { name, args } if args.is_empty() && gparams.iter().any(|g| g == name) => {
            if *concrete != Ty::Error {
                subst
                    .entry(name.clone())
                    .or_insert_with(|| concrete.clone());
            }
        }
        Ty::Named { name, args } => {
            if let Ty::Named {
                name: cname,
                args: cargs,
            } = concrete
                && name == cname
            {
                for (p, c) in args.iter().zip(cargs.iter()) {
                    unify_param_ty(p, c, gparams, subst);
                }
            }
        }
        Ty::List(pe) => {
            if let Ty::List(ce) = concrete {
                unify_param_ty(pe, ce, gparams, subst);
            }
        }
        Ty::Optional(pe) => {
            if let Ty::Optional(ce) = concrete {
                unify_param_ty(pe, ce, gparams, subst);
            }
        }
        Ty::Result { ok, err } => {
            if let Ty::Result { ok: cok, err: cerr } = concrete {
                unify_param_ty(ok, cok, gparams, subst);
                unify_param_ty(err, cerr, gparams, subst);
            }
        }
        Ty::Tuple(pes) => {
            if let Ty::Tuple(ces) = concrete {
                for (p, c) in pes.iter().zip(ces.iter()) {
                    unify_param_ty(p, c, gparams, subst);
                }
            }
        }
        Ty::Map { key, value } => {
            if let Ty::Map {
                key: ckey,
                value: cval,
            } = concrete
            {
                unify_param_ty(key, ckey, gparams, subst);
                unify_param_ty(value, cval, gparams, subst);
            }
        }
        _ => {}
    }
}

pub(crate) fn mangle_ty(ty: &Ty) -> String {
    match ty {
        Ty::I8 => "i8".to_string(),
        Ty::I16 => "i16".to_string(),
        Ty::I32 => "i32".to_string(),
        Ty::I64 => "i64".to_string(),
        Ty::U8 => "u8".to_string(),
        Ty::U16 => "u16".to_string(),
        Ty::U32 => "u32".to_string(),
        Ty::U64 => "u64".to_string(),
        Ty::F32 => "f32".to_string(),
        Ty::F64 => "f64".to_string(),
        Ty::Bool => "bool".to_string(),
        Ty::Str => "str".to_string(),
        Ty::Unit => "unit".to_string(),
        Ty::Named { name, args } => {
            if args.is_empty() {
                name.replace('.', "_")
            } else {
                let inner: Vec<String> = args.iter().map(mangle_ty).collect();
                format!("{}__{}", name.replace('.', "_"), inner.join("_"))
            }
        }
        Ty::List(e) => format!("list_{}", mangle_ty(e)),
        Ty::Optional(e) => format!("opt_{}", mangle_ty(e)),
        Ty::Result { ok, err } => format!("res_{}_{}", mangle_ty(ok), mangle_ty(err)),
        Ty::Tuple(es) => {
            let inner: Vec<String> = es.iter().map(mangle_ty).collect();
            format!("tup_{}", inner.join("_"))
        }
        Ty::Map { key, value } => format!("map_{}_{}", mangle_ty(key), mangle_ty(value)),
        Ty::Fn { params, ret } => {
            let inner: Vec<String> = params.iter().map(mangle_ty).collect();
            format!("fn{}_{}_{}", params.len(), inner.join("_"), mangle_ty(ret))
        }
        Ty::Mut(e) => format!("mut_{}", mangle_ty(e)),
        Ty::Error => "err".to_string(),
    }
}

fn instantiate_fn(
    tmpl: &MirFn,
    new_id: FnId,
    concrete_args: &[Ty],
    subst: &HashMap<String, Ty>,
) -> MirFn {
    let mut spec = tmpl.clone();
    let suffix: Vec<String> = concrete_args.iter().map(mangle_ty).collect();
    spec.sig.id = new_id;
    spec.sig.name = format!("{}__{}", tmpl.sig.name, suffix.join("_"));
    spec.sig.generic_params.clear();
    spec.sig.generic_bounds.clear();
    for p in &mut spec.sig.params {
        p.ty = subst_ty(&p.ty, subst);
    }
    spec.sig.return_type = subst_ty(&spec.sig.return_type, subst);

    for l in &mut spec.locals {
        l.ty = subst_ty(&l.ty, subst);
    }
    for c in &mut spec.contracts {
        for part in c.functions_mut() {
            part.ty = subst_ty(&part.ty, subst);
        }
    }
    subst_block(&mut spec.body, subst);
    spec.cfg.name = spec.sig.name.clone();
    for p in &mut spec.cfg.params {
        p.ty = subst_ty(&p.ty, subst);
    }
    for l in &mut spec.cfg.locals {
        l.ty = subst_ty(&l.ty, subst);
    }
    for t in &mut spec.cfg.temps {
        t.ty = subst_ty(&t.ty, subst);
    }
    spec.cfg.return_type = subst_ty(&spec.cfg.return_type, subst);
    spec
}

pub(crate) fn subst_ty(ty: &Ty, subst: &HashMap<String, Ty>) -> Ty {
    match ty {
        Ty::Named { name, args } => {
            if args.is_empty()
                && let Some(rep) = subst.get(name)
            {
                return rep.clone();
            }
            Ty::Named {
                name: name.clone(),
                args: args.iter().map(|a| subst_ty(a, subst)).collect(),
            }
        }
        Ty::List(e) => Ty::List(Box::new(subst_ty(e, subst))),
        Ty::Optional(e) => Ty::Optional(Box::new(subst_ty(e, subst))),
        Ty::Mut(e) => Ty::Mut(Box::new(subst_ty(e, subst))),
        Ty::Map { key, value } => Ty::Map {
            key: Box::new(subst_ty(key, subst)),
            value: Box::new(subst_ty(value, subst)),
        },
        Ty::Result { ok, err } => Ty::Result {
            ok: Box::new(subst_ty(ok, subst)),
            err: Box::new(subst_ty(err, subst)),
        },
        Ty::Tuple(es) => Ty::Tuple(es.iter().map(|e| subst_ty(e, subst)).collect()),
        Ty::Fn { params, ret } => Ty::Fn {
            params: params.iter().map(|p| subst_ty(p, subst)).collect(),
            ret: Box::new(subst_ty(ret, subst)),
        },
        other => other.clone(),
    }
}

pub(crate) fn subst_block(block: &mut MirBlock, subst: &HashMap<String, Ty>) {
    block.ty = subst_ty(&block.ty, subst);
    for stmt in &mut block.stmts {
        subst_stmt(stmt, subst);
    }
    if let Some(tail) = &mut block.tail_expr {
        subst_expr(tail, subst);
    }
}

fn subst_stmt(stmt: &mut MirStmt, subst: &HashMap<String, Ty>) {
    match stmt {
        MirStmt::Let { value, .. } | MirStmt::Defer { body: value, .. } | MirStmt::Expr(value) => {
            subst_expr(value, subst);
        }
        MirStmt::Assign { target, value, .. } => {
            subst_expr(target, subst);
            subst_expr(value, subst);
        }
        MirStmt::Return { value: Some(v), .. } => subst_expr(v, subst),
        MirStmt::Assert {
            condition, message, ..
        } => {
            subst_expr(condition, subst);
            if let Some(m) = message {
                subst_expr(m, subst);
            }
        }
        MirStmt::While {
            condition, body, ..
        } => {
            subst_expr(condition, subst);
            subst_block(body, subst);
        }
        MirStmt::For {
            pattern,
            plan,
            body,
            ..
        } => {
            subst_pattern(pattern, subst);
            plan.visit_exprs_mut(|expr| subst_expr(expr, subst));
            plan.item_type = subst_ty(&plan.item_type, subst);
            if let MirIterationSource::Range(range) = &mut plan.source {
                range.ty = subst_ty(&range.ty, subst);
            }
            subst_block(body, subst);
        }
        MirStmt::Const(_) | MirStmt::Return { value: None, .. } => {}
    }
}

fn subst_pattern(pat: &mut HirPattern, subst: &HashMap<String, Ty>) {
    pat.ty = subst_ty(&pat.ty, subst);
    match &mut pat.kind {
        HirPatternKind::Some(inner) | HirPatternKind::Ok(inner) | HirPatternKind::Err(inner) => {
            subst_pattern(inner, subst)
        }
        HirPatternKind::Tuple(elems) | HirPatternKind::EnumVariant { args: elems, .. } => {
            for e in elems {
                subst_pattern(e, subst);
            }
        }
        HirPatternKind::StructVariant { fields, .. } => {
            for (_, p) in fields {
                subst_pattern(p, subst);
            }
        }
        _ => {}
    }
}

pub(crate) fn subst_expr(expr: &mut MirExpr, subst: &HashMap<String, Ty>) {
    expr.ty = subst_ty(&expr.ty, subst);
    match &mut expr.kind {
        MirExprKind::Call { callee, args } => {
            match callee {
                MirCallee::Method { receiver, .. }
                | MirCallee::BuiltinFloatUnary(_, receiver)
                | MirCallee::BuiltinFloatMinMax { receiver, .. } => subst_expr(receiver, subst),
                MirCallee::Dynamic(inner) => subst_expr(inner, subst),
                MirCallee::BuiltinCast(t) => *t = subst_ty(t, subst),
                _ => {}
            }
            for a in args {
                subst_expr(&mut a.expr, subst);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for p in parts {
                if let MirStringPart::Expr { expr: inner, .. } = p {
                    subst_expr(inner, subst);
                }
            }
        }
        MirExprKind::ListLit(elems) | MirExprKind::TupleLit(elems) => {
            for e in elems {
                subst_expr(e, subst);
            }
        }
        MirExprKind::MapLit(entries) => {
            for e in entries {
                subst_expr(&mut e.key, subst);
                subst_expr(&mut e.value, subst);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            for f in fields {
                subst_expr(&mut f.value, subst);
            }
        }
        MirExprKind::Lambda { params, body } => {
            for p in params {
                p.ty = subst_ty(&p.ty, subst);
            }
            subst_expr(body, subst);
        }
        MirExprKind::Unary { operand: body, .. }
        | MirExprKind::Try(body)
        | MirExprKind::Old { inner: body, .. } => subst_expr(body, subst),
        MirExprKind::Binary {
            left,
            right,
            value_eq_requirement,
            ..
        } => {
            subst_expr(left, subst);
            subst_expr(right, subst);
            if let Some(requirement) = value_eq_requirement {
                requirement.operand_ty = subst_ty(&requirement.operand_ty, subst);
            }
        }
        MirExprKind::Field { base, .. } => subst_expr(base, subst),
        MirExprKind::Index { base, index } => {
            subst_expr(base, subst);
            subst_expr(index, subst);
        }
        MirExprKind::Match { scrutinee, arms } => {
            subst_expr(scrutinee, subst);
            for a in arms {
                subst_pattern(&mut a.pattern, subst);
                if let Some(g) = &mut a.guard {
                    subst_expr(g, subst);
                }
                subst_expr(&mut a.body, subst);
            }
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            subst_expr(condition, subst);
            subst_block(then_branch, subst);
            if let Some(eb) = else_branch {
                subst_expr(eb, subst);
            }
        }
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => subst_block(b, subst),
        _ => {}
    }
}
