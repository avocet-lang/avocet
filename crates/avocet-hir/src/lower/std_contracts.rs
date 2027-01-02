//! Contracts of linked functions (RFC-0026).
//!
//! A call of a linked function that declares `requires` or `ensures` runs a function generated
//! for the call: it has the signature and the clauses of the declaration, and its body calls the
//! implementation. The clauses are therefore checked like those of any function, in every
//! backend, with the same order of evaluation, `old(...)`, ownership and cancellation.
//!
//! The functions of [`INTRINSIC_CONTRACTS`] are the exception: the code generated for them
//! checks their clauses.

use super::std_sys::runtime_call;
use super::trait_contracts::rename_parameters;
use super::*;
use crate::hir::{InheritedClause, STD_CALL_FN};
use crate::stdlib::{Function, bindings::INTRINSIC_CONTRACTS};

/// The functions generated for calls in a module.
#[derive(Default)]
pub(super) struct StdCallFns {
    /// By the function and the location of the call, since a call can be checked twice.
    known: HashMap<(String, ByteSpan), FnId>,
    pub functions: Vec<HirFn>,
}

impl BodyChecker<'_, '_> {
    /// The call of `function` with arguments that were checked.
    pub(super) fn linked_call(
        &mut self,
        function: &'static Function,
        args: Vec<HirExpr>,
        span: ByteSpan,
    ) -> HirExpr {
        let name = function.qualified_name();
        let call = runtime_call(&name, args, function.ret.clone(), span);
        let HirExprKind::Call { args, .. } = &call.kind else {
            return call;
        };
        if !function.is_extern
            || function.contracts.is_empty()
            || INTRINSIC_CONTRACTS.iter().any(|(f, _)| *f == name)
            || args.len() != function.params.len()
        {
            return call;
        }
        let known = self.lowerer.std_calls.known.get(&(name.clone(), span));
        let id = match known.copied() {
            Some(id) => id,
            None => self.lowerer.checked_std_fn(function, span),
        };
        let HirExprKind::Call { args, .. } = call.kind else {
            unreachable!("the call was made above");
        };
        HirExpr {
            kind: HirExprKind::Call {
                callee: HirCallee::Function(id),
                args,
            },
            ty: call.ty,
            span,
        }
    }
}

impl Lowerer<'_> {
    /// Generates the function that checks the contracts of `function` for the call at `span`.
    fn checked_std_fn(&mut self, function: &Function, span: ByteSpan) -> FnId {
        let id = FnId(self.fn_sigs.len());
        let name = function.qualified_name();
        let index = self.std_calls.known.len();
        let params: Vec<HirParam> = function
            .params
            .iter()
            .enumerate()
            .map(|(at, p)| HirParam {
                local_id: LocalId(at),
                name: p.name.clone(),
                is_mut: false,
                is_self: false,
                ty: p.ty.clone(),
                has_default: false,
                span,
                insert_mut_at: span.start,
            })
            .collect();
        let sig = FnSig {
            id,
            is_pub: false,
            is_async: function.is_async,
            name: format!("{}{STD_CALL_FN}{index}", name.replace('.', "$")),
            generic_params: function.generic_params.clone(),
            generic_bounds: Vec::new(),
            params,
            return_type: function.ret.clone(),
            contract_texts: Vec::new(),
            inline_hint: false,
            contract_blocker: None,
            span,
        };
        self.fn_sigs.push(sig.clone());
        self.std_calls.known.insert((name.clone(), span), id);

        // The clauses name the declaration's parameters and nothing of this module.
        let self_ty = self.current_self_ty.take();
        let mut ctx = BodyChecker::for_signature(self, &sig);
        let contracts: Vec<HirContract> = function
            .contracts
            .iter()
            .map(|clause| {
                let checked = ctx.check_clause(clause);
                let own = sig
                    .params
                    .iter()
                    .map(|p| (p.name.as_str(), p.name.as_str()));
                let (raw_text, names_parameters_only) =
                    rename_parameters(&clause.raw_text, &own.collect());
                HirContract {
                    raw_text,
                    // A location in the declaration is not one in this module.
                    span,
                    inherited: Some(InheritedClause {
                        module: Some(function.module.clone()),
                        span: clause.span,
                        names_parameters_only,
                    }),
                    ..checked
                }
            })
            .collect();
        let mut locals = ctx.locals;
        self.current_self_ty = self_ty;
        for local in &mut locals {
            local.decl_span = span;
        }

        let args = sig
            .params
            .iter()
            .map(|p| HirExpr {
                kind: HirExprKind::Local(p.local_id),
                ty: p.ty.clone(),
                span,
            })
            .collect();
        let mut value = runtime_call(&name, args, function.ret.clone(), span);
        if function.is_async {
            value = HirExpr {
                ty: value.ty.clone(),
                kind: HirExprKind::Unary {
                    op: ast::UnaryOp::Await,
                    operand: Box::new(value),
                },
                span,
            };
        }
        self.std_calls.functions.push(HirFn {
            body: HirBlock {
                stmts: Vec::new(),
                ty: value.ty.clone(),
                // Empty, so that no local of a clause looks like one of the body.
                span: ByteSpan::point(span.start),
                tail_expr: Some(Box::new(value)),
                ends_return: false,
            },
            sig,
            locals,
            contracts,
        });
        id
    }
}

/// The problems in the contracts that `module` declares: names and types that do not exist, and
/// operations that a contract clause cannot use. A call never reports them.
pub(crate) fn module_contract_problems(module: &crate::stdlib::Module) -> Vec<Diagnostic> {
    let mut lowerer = Lowerer::new(&module.source, None);
    for function in module
        .functions
        .iter()
        .filter(|f| f.is_extern && !f.contracts.is_empty())
    {
        lowerer.checked_std_fn(function, function.span);
    }
    let mut functions = std::mem::take(&mut lowerer.std_calls.functions);
    for clause in functions.iter_mut().flat_map(|f| &mut f.contracts) {
        clause.inherited = None;
    }
    lowerer.check_contract_calls(&mut functions, &mut [], &[]);
    lowerer.diagnostics
}

/// The problems in the contracts that `catalog` declares: names and types that do not exist, and
/// operations that a contract clause cannot use. A call never reports them.
pub(crate) fn contract_problems(catalog: &'static crate::stdlib::Catalog) -> Vec<Diagnostic> {
    catalog
        .modules()
        .iter()
        .flat_map(module_contract_problems)
        .collect()
}
