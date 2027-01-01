//! Contracts of trait methods (ADR-0030).
//!
//! The condition of each `requires` and `ensures` of a trait method, and each `old(...)` in it,
//! becomes a function of the trait's module: names in a clause mean what they mean where it is
//! written. A method that implements the trait method inherits the clauses, each as a clause of
//! its own whose condition calls these functions.

use super::*;
use crate::hir::{
    InheritedClause, TRAIT_CLAUSE_FN, TraitClause, TraitClauseFn, TraitMethodContracts,
};
use avocet_lexer::TokenKind;

/// What a clause reads while it is checked as the body of a function.
#[derive(Default)]
pub(super) struct ClauseParts {
    pub reads: HashSet<LocalId>,
    olds: Vec<OldOperand>,
    in_old: bool,
    result: Option<LocalId>,
}

struct OldOperand {
    /// The parameter that receives the value.
    local: LocalId,
    value: HirExpr,
    raw_text: String,
    reads: HashSet<LocalId>,
}

impl ClauseParts {
    pub(super) fn read(&mut self, local: LocalId) {
        self.reads.insert(local);
    }
}

/// The conditions of this module that belong to no function: contracts of trait methods and
/// invariants of structs.
#[derive(Default)]
pub(super) struct ConditionFns {
    /// The functions generated for them.
    pub functions: Vec<HirFn>,
    /// The conditions as written, for the rules about what they may contain. Each trait method,
    /// or struct with its fields as parameters, is a function without a body here, next to the
    /// type parameters of the trait.
    pub owners: Vec<(HirFn, Vec<String>)>,
}

impl BodyChecker<'_, '_> {
    fn clause_parameter(&mut self, name: String, ty: &Ty, span: ByteSpan) -> HirExpr {
        let origin = BindingOrigin::Let {
            insert_mut_at: span.start,
        };
        let id = self.add_local(name, false, ty.clone(), span, origin);
        HirExpr {
            kind: HirExprKind::Local(id),
            ty: ty.clone(),
            span,
        }
    }

    /// `result` in a clause that becomes a function.
    pub(super) fn result_as_parameter(&mut self, ty: Ty, span: ByteSpan) -> HirExpr {
        let known = self.clause_parts.as_ref().and_then(|parts| parts.result);
        if let Some(id) = known {
            return HirExpr {
                kind: HirExprKind::Local(id),
                ty,
                span,
            };
        }
        let expr = self.clause_parameter("$result".into(), &ty, span);
        if let (HirExprKind::Local(id), Some(parts)) = (&expr.kind, &mut self.clause_parts) {
            parts.result = Some(*id);
        }
        expr
    }

    /// `old(inner)` in a clause that becomes a function. One inside another reads the same
    /// state, so only the outer one becomes a parameter.
    pub(super) fn old_as_parameter(
        &mut self,
        inner: &ast::Expr,
        raw_text: &str,
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HirExpr {
        let mut outer = self.clause_parts.take().unwrap_or_default();
        self.clause_parts = Some(ClauseParts {
            in_old: true,
            result: outer.result,
            ..ClauseParts::default()
        });
        let value = self.check_expr(inner, expect_ty);
        let parts = self.clause_parts.take().unwrap_or_default();
        outer.result = parts.result;
        if outer.in_old {
            outer.reads.extend(parts.reads);
            self.clause_parts = Some(outer);
            return value;
        }
        let expr = self.clause_parameter(format!("$old{}", outer.olds.len()), &value.ty, span);
        if let HirExprKind::Local(local) = expr.kind {
            outer.olds.push(OldOperand {
                local,
                value,
                raw_text: raw_text.to_string(),
                reads: parts.reads,
            });
        }
        self.clause_parts = Some(outer);
        expr
    }
}

impl Lowerer<'_> {
    /// Checks the contracts of the traits of this module and records them for the
    /// implementations.
    pub(super) fn lower_trait_contracts(&mut self, program: &ast::Program) -> ConditionFns {
        let mut out = ConditionFns::default();
        let traits = program.items.iter().filter_map(|item| match item {
            ast::Item::Trait(t) => Some(t),
            _ => None,
        });
        for (at, t) in traits.enumerate() {
            let mut generics = vec!["Self".to_string()];
            generics.extend(self.traits[at].generic_params.iter().cloned());
            self.current_self_ty = Some(Ty::Named {
                name: "Self".to_string(),
                args: Vec::new(),
            });
            let mut contracts = Vec::with_capacity(t.methods.len());
            for (m_idx, m) in t.methods.iter().enumerate() {
                let mut sig = self.traits[at].methods[m_idx].clone();
                sig.generic_bounds
                    .push(("Self".to_string(), t.name.name.clone()));
                let mut functions = ClauseFunctions {
                    owner: format!("{}{TRAIT_CLAUSE_FN}{}", t.name.name, m.name.name),
                    sig: &sig,
                    generics: &generics,
                    first: out.functions.len(),
                    out: &mut out.functions,
                };
                let clauses = m
                    .contracts
                    .iter()
                    .map(|clause| self.lower_trait_clause(clause, &mut functions))
                    .collect();
                contracts.push(TraitMethodContracts {
                    clauses,
                    site: Some(self.site(m.name.span, "the trait declares this method here")),
                });
                if m.contracts.is_empty() {
                    continue;
                }
                let mut ctx = BodyChecker::for_signature(self, &sig);
                let contracts = m.contracts.iter().map(|c| ctx.check_clause(c)).collect();
                let method = HirFn {
                    locals: ctx.locals,
                    contracts,
                    body: HirBlock {
                        stmts: Vec::new(),
                        tail_expr: None,
                        ty: Ty::Unit,
                        span: m.span,
                        ends_return: false,
                    },
                    sig,
                };
                out.owners.push((method, generics.clone()));
            }
            self.current_self_ty = None;
            self.traits[at].contracts = contracts;
        }
        out
    }

    fn site(&self, span: ByteSpan, label: &str) -> DiagnosticSpan {
        self.source
            .diagnostic_span(span, SpanRole::Secondary, Some(label.into()), true)
    }

    fn lower_trait_clause(
        &mut self,
        clause: &ast::ContractClause,
        functions: &mut ClauseFunctions<'_>,
    ) -> TraitClause {
        let mut ctx = BodyChecker::for_signature(self, functions.sig);
        ctx.clause_parts = Some(ClauseParts::default());
        let condition = ctx.check_clause(clause).condition;
        let parts = ctx.clause_parts.take().unwrap_or_default();
        let locals = ctx.locals;
        let mut extra = Vec::new();
        let mut olds = Vec::new();
        for old in parts.olds {
            extra.push(old.local);
            let part = (old.value, old.raw_text);
            olds.push(functions.add(self, part, &locals, &old.reads, &[]));
        }
        extra.extend(parts.result);
        let part = (condition, clause.raw_text.clone());
        TraitClause {
            kind: clause.kind,
            raw_text: clause.raw_text.clone(),
            span: clause.span,
            site: Some(self.site(clause.span, "the trait's precondition is defined here")),
            check: functions.add(self, part, &locals, &parts.reads, &extra),
            olds,
            reads_result: parts.result.is_some(),
        }
    }

    /// Gives `method`, declared by `decl` in an implementation of `found`, the contracts of the
    /// trait method. `subst` has the types for `Self` and the trait's type parameters.
    pub(super) fn inherit_contracts(
        &mut self,
        decl: &ast::FnDecl,
        method: &mut HirFn,
        found: &ResolvedTrait,
        subst: &HashMap<String, Ty>,
    ) {
        let Some((declared, contracts)) = found
            .methods
            .iter()
            .zip(&found.contracts)
            .find(|(m, _)| m.name == method.sig.name)
        else {
            return;
        };
        for clause in &decl.contracts {
            if clause.kind != ast::ContractKind::Requires {
                continue;
            }
            let mut diagnostic = Diagnostic::builder(
                ErrorCode::E4032,
                format!(
                    "Method '{}' implements trait '{}' and cannot have a 'requires' clause.",
                    method.sig.name, found.name
                ),
            )
            .with_span(self.source.diagnostic_span(
                clause.span,
                SpanRole::Primary,
                Some("a caller that knows only the trait cannot meet this condition".into()),
                true,
            ));
            let own = contracts.clauses.iter().find(|c| c.kind == clause.kind);
            let site = own.map_or(&contracts.site, |c| &c.site);
            if let Some(site) = site {
                diagnostic = diagnostic.with_span(site.clone());
            }
            self.diagnostics.push(diagnostic.build());
        }
        if declared.params.len() != method.sig.params.len() {
            return;
        }

        let names: HashMap<&str, &str> = declared
            .params
            .iter()
            .zip(&method.sig.params)
            .map(|(theirs, ours)| (theirs.name.as_str(), ours.name.as_str()))
            .collect();
        let inherited: Vec<HirContract> = contracts
            .clauses
            .iter()
            .map(|clause| {
                let span = method.sig.span;
                let mut args: Vec<HirExpr> = clause
                    .olds
                    .iter()
                    .map(|old| HirExpr {
                        ty: old.ty.substitute(subst),
                        kind: HirExprKind::Old {
                            inner: Box::new(self.clause_call(found, old, method, subst, vec![])),
                            raw_text: old.raw_text.clone(),
                        },
                        span,
                    })
                    .collect();
                if clause.reads_result {
                    args.push(HirExpr {
                        kind: HirExprKind::ResultRef,
                        ty: method.sig.return_type.clone(),
                        span,
                    });
                }
                let (raw_text, names_parameters_only) = rename_parameters(&clause.raw_text, &names);
                HirContract {
                    kind: clause.kind,
                    condition: self.clause_call(found, &clause.check, method, subst, args),
                    raw_text,
                    span: if found.module.is_some() {
                        span
                    } else {
                        clause.span
                    },
                    inherited: Some(InheritedClause {
                        module: found.module.clone(),
                        span: clause.span,
                        names_parameters_only,
                    }),
                }
            })
            .collect();
        method
            .sig
            .contract_texts
            .splice(0..0, inherited.iter().map(|c| c.raw_text.clone()));
        method.contracts.splice(0..0, inherited);
    }

    /// The call of a function generated for a clause, with the parameters of `method` it reads.
    fn clause_call(
        &self,
        found: &ResolvedTrait,
        f: &TraitClauseFn,
        method: &HirFn,
        subst: &HashMap<String, Ty>,
        extra: Vec<HirExpr>,
    ) -> HirExpr {
        let span = method.sig.span;
        let mut args: Vec<HirExpr> = f
            .params
            .iter()
            .map(|&at| {
                let param = &method.sig.params[at];
                HirExpr {
                    kind: HirExprKind::Local(param.local_id),
                    ty: param.ty.clone(),
                    span,
                }
            })
            .collect();
        args.extend(extra);
        let callee = match &found.module {
            Some(module) => HirCallee::ImportedFunction {
                module: module.clone(),
                name: f.name.clone(),
                param_muts: vec![false; args.len()],
            },
            None => {
                let id = self.fn_sigs.iter().position(|sig| sig.name == f.name);
                HirCallee::Function(FnId(id.unwrap_or_default()))
            }
        };
        HirExpr {
            kind: HirExprKind::Call { callee, args },
            ty: f.ty.substitute(subst),
            span,
        }
    }
}

/// The functions generated for the contracts of a trait method or the invariants of a struct.
pub(super) struct ClauseFunctions<'a> {
    pub owner: String,
    /// The method, or a function whose parameters are the fields of the struct.
    pub sig: &'a FnSig,
    /// `Self` and the type parameters of the trait.
    pub generics: &'a [String],
    /// The number of functions in `out` that belong to other declarations.
    pub first: usize,
    pub out: &'a mut Vec<HirFn>,
}

impl ClauseFunctions<'_> {
    /// Adds a function that computes `value`. It takes the parameters of the method in `reads`,
    /// then the locals in `extra`.
    pub(super) fn add(
        &mut self,
        lowerer: &mut Lowerer<'_>,
        (value, raw_text): (HirExpr, String),
        locals: &[LocalInfo],
        reads: &HashSet<LocalId>,
        extra: &[LocalId],
    ) -> TraitClauseFn {
        let mut locals = locals.to_vec();
        let mut params = Vec::new();
        let mut positions = Vec::new();
        for (at, p) in self.sig.params.iter().enumerate() {
            locals[p.local_id.0].is_mut = false;
            if reads.contains(&p.local_id) {
                positions.push(at);
                params.push(HirParam {
                    is_mut: false,
                    is_self: false,
                    has_default: false,
                    ..p.clone()
                });
            } else {
                // Not a variable of this function, whose type arguments may leave it open.
                locals[p.local_id.0].ty = Ty::Unit;
            }
        }
        params.extend(extra.iter().map(|id| {
            let local = &locals[id.0];
            HirParam {
                local_id: *id,
                name: local.name.clone(),
                is_mut: false,
                is_self: false,
                ty: local.ty.clone(),
                has_default: false,
                span: local.decl_span,
                insert_mut_at: local.decl_span.start,
            }
        }));
        // A call binds the type parameters from its arguments.
        let mentioned = |g: &&String| {
            let erased = HashMap::from([((*g).clone(), Ty::Error)]);
            params.iter().any(|p| p.ty.substitute(&erased) != p.ty)
        };
        let generic_params: Vec<String> = self
            .generics
            .iter()
            .chain(&self.sig.generic_params)
            .filter(mentioned)
            .cloned()
            .collect();
        let mut generic_bounds = self.sig.generic_bounds.clone();
        generic_bounds.retain(|(g, _)| generic_params.contains(g));
        let sig = FnSig {
            id: FnId(lowerer.fn_sigs.len()),
            is_pub: false,
            is_async: false,
            name: format!("{}${}", self.owner, self.out.len() - self.first),
            generic_params,
            generic_bounds,
            params,
            return_type: value.ty.clone(),
            contract_texts: Vec::new(),
            inline_hint: false,
            contract_blocker: None,
            span: value.span,
        };
        lowerer.fn_sigs.push(sig.clone());
        let f = TraitClauseFn {
            name: sig.name.clone(),
            params: positions,
            ty: value.ty.clone(),
            raw_text,
        };
        self.out.push(HirFn {
            sig,
            locals,
            contracts: Vec::new(),
            body: HirBlock {
                stmts: Vec::new(),
                ty: value.ty.clone(),
                span: value.span,
                tail_expr: Some(Box::new(value)),
                ends_return: false,
            },
        });
        f
    }
}

/// `text` with the parameters of an implementation in place of the trait's, and whether it
/// names nothing else.
pub(super) fn rename_parameters(text: &str, names: &HashMap<&str, &str>) -> (String, bool) {
    let source = SourceFile::new("", text);
    let mut out = String::new();
    let mut only_parameters = true;
    let mut end = 0;
    let mut after_dot = false;
    for token in avocet_lexer::lex(&source).tokens {
        if let (TokenKind::Ident(name), false) = (&token.kind, after_dot) {
            match names.get(name.as_str()) {
                Some(ours) => {
                    out.push_str(&text[end..token.span.start]);
                    out.push_str(ours);
                    end = token.span.end;
                }
                None => only_parameters = false,
            }
        }
        after_dot = token.kind == TokenKind::Dot;
    }
    out.push_str(&text[end..]);
    (out, only_parameters)
}
