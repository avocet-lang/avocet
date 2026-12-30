//! The `invariant` clauses of structs.
//!
//! Each condition becomes a function of the struct's module that takes the fields it reads
//! ([`invariant_fn`](crate::hir::invariant_fn)). Names in it mean what they mean where it is
//! written, and every module that builds or changes a record calls the same function.

use super::trait_contracts::{ClauseFunctions, ClauseParts, ConditionFns};
use super::*;
use crate::hir::{HirInvariant, INVARIANT_FN};

impl Lowerer<'_> {
    pub(super) fn lower_invariants(
        &mut self,
        s: &ast::StructDecl,
        fields: &[HirStructField],
        generic_params: Vec<String>,
        conditions: &mut ConditionFns,
    ) -> Vec<HirInvariant> {
        if s.invariants.is_empty() {
            return Vec::new();
        }
        let params = fields.iter().enumerate().map(|(at, field)| HirParam {
            local_id: LocalId(at),
            name: field.name.clone(),
            is_mut: false,
            is_self: false,
            ty: field.ty.clone(),
            has_default: false,
            span: field.span,
            insert_mut_at: field.span.start,
        });
        let sig = FnSig {
            id: FnId(self.fn_sigs.len()),
            is_pub: false,
            is_async: false,
            name: s.name.name.clone(),
            generic_params,
            generic_bounds: Vec::new(),
            params: params.collect(),
            // `return` and `?` have no function to leave.
            return_type: Ty::Error,
            contract_texts: Vec::new(),
            inline_hint: false,
            contract_blocker: None,
            span: s.name.span,
        };
        let mut functions = ClauseFunctions {
            owner: format!("{}{}", sig.name, INVARIANT_FN.trim_end_matches('$')),
            sig: &sig,
            generics: &[],
            first: conditions.functions.len(),
            out: &mut conditions.functions,
        };
        let mut invariants = Vec::with_capacity(s.invariants.len());
        for clause in &s.invariants {
            let mut ctx = BodyChecker::for_signature(self, &sig);
            ctx.clause_parts = Some(ClauseParts::default());
            let condition = ctx.check_expr(&clause.condition, Some(&Ty::Bool));
            ctx.expect_assignable(&Ty::Bool, &condition.ty, condition.span, "struct invariant");
            let reads = ctx.clause_parts.take().unwrap_or_default().reads;
            let locals = ctx.locals;
            conditions.owners.push((
                HirFn {
                    locals: locals.clone(),
                    contracts: vec![HirContract {
                        kind: ast::ContractKind::Requires,
                        condition: condition.clone(),
                        raw_text: clause.raw_text.clone(),
                        span: clause.span,
                        inherited: None,
                    }],
                    body: HirBlock {
                        stmts: Vec::new(),
                        tail_expr: None,
                        ty: Ty::Unit,
                        span: clause.span,
                        ends_return: false,
                    },
                    sig: sig.clone(),
                },
                Vec::new(),
            ));
            let part = (condition, clause.raw_text.clone());
            let check = functions.add(self, part, &locals, &reads, &[]);
            invariants.push(HirInvariant {
                reads: check.params,
                raw_text: clause.raw_text.clone(),
                span: clause.span,
            });
        }
        invariants
    }
}
