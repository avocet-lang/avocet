//! Contract clauses as functions (RFC-0030).
//!
//! Every `requires` and `ensures` condition, and every `old(...)` operand, becomes a function of
//! its own that borrows what the expression reads. The CFG of the declaring function calls it
//! and checks the result, so a clause is lowered, optimized and released like any function
//! body, and no backend evaluates contract expressions itself.

use std::collections::HashSet;

use avocet_diag::ByteSpan;
use avocet_hir::{
    FnId, FnSig, HirContract, HirExpr, HirExprKind, HirParam, InheritedClause, LocalId, LocalInfo,
    Ty,
};
use avocet_parser::{BinaryOp, ContractKind};
use serde::{Deserialize, Serialize};

use crate::mir::{MirBlock, MirExpr, MirExprKind};

/// A `requires` or `ensures` clause.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirContract {
    pub kind: ContractKind,
    pub raw_text: String,
    pub span: ByteSpan,
    /// Set for a clause of the trait method that the method implements (ADR-0030).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherited: Option<InheritedClause>,
    /// Evaluates the condition. After the parameters it takes [`Self::olds`] and, if
    /// [`Self::reads_result`], the returned value.
    pub check: ClauseFn,
    /// Evaluate the operands of `old(...)` at entry.
    pub olds: Vec<ClauseFn>,
    pub reads_result: bool,
    /// Pairs of list parameters whose lengths a `requires` clause states to be equal.
    pub equal_lengths: Vec<(LocalId, LocalId)>,
}

/// A function generated for a part of a clause.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClauseFn {
    pub id: FnId,
    /// The parameters of the declaring function it takes, by their locals.
    pub params: Vec<LocalId>,
    pub ty: Ty,
}

impl MirContract {
    /// The text of the condition in the CFG, which identifies the clause among those of its
    /// function. LLVM takes facts about parameters from the text of a `requires`, so names
    /// that mean something else where the clause was written are kept from looking like them.
    pub fn condition(&self) -> String {
        let keyword = match self.kind {
            ContractKind::Requires => "requires",
            ContractKind::Ensures => "ensures",
        };
        let text = crate::cfg_builder::strip_contract_keyword(&self.raw_text, keyword);
        match &self.inherited {
            Some(clause)
                if self.kind == ContractKind::Requires && !clause.names_parameters_only =>
            {
                let words: Vec<&str> = text.split_whitespace().collect();
                format!("'{}'", words.join("_"))
            }
            _ => text,
        }
    }

    pub(crate) fn functions_mut(&mut self) -> impl Iterator<Item = &mut ClauseFn> {
        self.olds.iter_mut().chain(std::iter::once(&mut self.check))
    }
}

/// A generated function without its CFG.
pub(crate) struct ClauseBody {
    pub sig: FnSig,
    pub locals: Vec<LocalInfo>,
    pub body: MirBlock,
}

/// The first part of the names of generated functions, and the part of a clause they are for.
/// `$read$` functions evaluate the `old(...)` operands that are not reference counted.
const NAMES: [(&str, &str); 4] = [
    ("$requires$", "requires"),
    ("$ensures$", "ensures"),
    ("$old$", "old"),
    ("$read$", "old"),
];

/// Precedes the code of a character that a symbol cannot have, as in the type `Box<T>`.
const ESCAPE: &str = "$-";

/// Whether `callee` is a function generated for a part of a clause.
pub fn is_clause_fn(callee: &str) -> bool {
    NAMES.iter().any(|(prefix, _)| callee.starts_with(prefix))
}

/// Whether an object symbol is that of a function generated for a part of a clause.
pub fn is_clause_symbol(symbol: &str) -> bool {
    NAMES
        .iter()
        .any(|(prefix, _)| symbol.contains(&format!("_{prefix}")))
}

/// A function's name for messages: `requires of f` for a function that a clause of `f` became.
pub fn source_function(name: &str) -> String {
    if let Some((owner, _)) = name.split_once(avocet_hir::INVARIANT_FN) {
        return format!("invariant of {owner}");
    }
    NAMES
        .iter()
        .find_map(|(prefix, part)| {
            let (owner, _) = name.strip_prefix(prefix)?.rsplit_once('$')?;
            let mut parts = owner.split(ESCAPE);
            let mut owner = parts.next()?.to_string();
            for part in parts {
                let (code, rest) = part.split_at_checked(2)?;
                owner.push(char::from(u8::from_str_radix(code, 16).ok()?));
                owner.push_str(rest);
            }
            // `Item.lib--Named-label` is `Item.label`.
            let owner = match owner.rsplit_once('-') {
                Some((owner, method)) => {
                    let (ty, _) = owner.rsplit_once('.').unwrap_or((owner, ""));
                    format!("{ty}.{method}")
                }
                None => owner,
            };
            Some(format!("{part} of {}", owner.replace('$', ".")))
        })
        .unwrap_or_else(|| crate::source_method_name(name).to_string())
}

/// Whether a call of `callee` leaves the reference counts of its arguments as they were: the
/// result of a clause function that computes a scalar cannot hold on to anything it borrowed.
pub(crate) fn shares_nothing(callee: &str) -> bool {
    ["$requires$", "$ensures$", "$read$"]
        .iter()
        .any(|prefix| callee.starts_with(prefix))
        || callee.contains(avocet_hir::INVARIANT_FN)
}

/// Generates the functions of the clauses of one function or method.
pub(crate) struct ClauseBuilder<'a> {
    pub sig: &'a FnSig,
    /// The CFG name of the declaring function.
    pub owner: &'a str,
    /// Type parameters of the surrounding `impl`, which precede the function's own.
    pub impl_generics: &'a [String],
    pub locals: &'a [LocalInfo],
    pub body_span: ByteSpan,
    /// The ID of the first function in `out`.
    pub first_id: usize,
    /// The number of functions in `out` that belong to other declarations.
    pub first_out: usize,
    pub out: &'a mut Vec<ClauseBody>,
}

impl ClauseBuilder<'_> {
    /// `condition` is the lowered form of the condition of `clause`.
    pub(crate) fn clause(&mut self, clause: &HirContract, mut condition: MirExpr) -> MirContract {
        let kind = clause.kind;
        let mut locals = self.clause_locals();
        let mut olds = Vec::new();
        let mut old_locals = Vec::new();
        let mut result = None;
        if matches!(&clause.inherited, Some(from) if from.module.is_some()) {
            // The locations in another module would be read as locations in this one.
            visit_expr(&mut condition, &mut |expr| expr.span = clause.span);
        }
        // Operands come first, so an `old(...)` inside another is gone when the outer one is
        // reached: it reads the same state.
        visit_expr(&mut condition, &mut |expr| match &mut expr.kind {
            MirExprKind::Old { inner, .. } => {
                let mut inner = (**inner).clone();
                visit_expr(&mut inner, &mut |expr| {
                    if let MirExprKind::Local(id) = &expr.kind
                        && let Some(at) = old_locals.iter().position(|old| old == id)
                    {
                        let (_, source): &(ClauseFn, MirExpr) = &olds[at];
                        *expr = source.clone();
                    }
                });
                let id = LocalId(locals.len());
                let ty = expr.ty.clone();
                locals.push(clause_local(
                    id,
                    format!("$old{}", olds.len()),
                    &ty,
                    expr.span,
                ));
                old_locals.push(id);
                olds.push((
                    ClauseFn {
                        id: FnId(0),
                        params: Vec::new(),
                        ty,
                    },
                    inner,
                ));
                expr.kind = MirExprKind::Local(id);
            }
            MirExprKind::ResultRef => {
                let id = *result.get_or_insert_with(|| {
                    let id = LocalId(locals.len());
                    locals.push(clause_local(id, "$result".into(), &expr.ty, expr.span));
                    id
                });
                expr.kind = MirExprKind::Local(id);
            }
            _ => {}
        });

        // An `old(...)` read only inside another one is not needed after the entry.
        let used = read_locals(&mut condition);
        let mut generated = Vec::new();
        let mut extra = Vec::new();
        for (id, (mut old, inner)) in old_locals.into_iter().zip(olds) {
            if used.contains(&id) {
                let word = if crate::needs_rc(&old.ty) {
                    "old"
                } else {
                    "read"
                };
                let name = self.name(word);
                old = self.function(name, inner, old.ty, locals.clone(), &[]);
                generated.push(old);
                extra.push(id);
            }
        }
        extra.extend(result);
        let word = match kind {
            ContractKind::Requires => "requires",
            ContractKind::Ensures => "ensures",
        };
        let name = self.name(word);
        let check = self.function(name, condition, Ty::Bool, locals, &extra);
        let mut equal_lengths = Vec::new();
        if kind == ContractKind::Requires {
            equal_list_lengths(&clause.condition, &mut equal_lengths);
        }
        MirContract {
            kind,
            raw_text: clause.raw_text.clone(),
            span: clause.span,
            inherited: clause.inherited.clone(),
            check,
            olds: generated,
            reads_result: result.is_some(),
            equal_lengths,
        }
    }

    fn name(&self, word: &str) -> String {
        // A `.` in the name of a callee separates a module or a type from it.
        let owner = self.owner.replace(" as ", "$").replace('.', "$");
        let owner: String = owner
            .bytes()
            .map(|b| match b {
                b if b.is_ascii_alphanumeric() || b"_$-".contains(&b) => char::from(b).to_string(),
                b => format!("{ESCAPE}{b:02x}"),
            })
            .collect();
        format!("${word}${owner}${}", self.out.len() - self.first_out)
    }

    /// The locals clauses can use: they precede the first one that the body declares.
    fn clause_locals(&self) -> Vec<LocalInfo> {
        let body = self.body_span;
        let end = self
            .locals
            .iter()
            .position(|l| {
                let at = l.decl_span;
                at.start < at.end && body.start <= at.start && at.end <= body.end
            })
            .unwrap_or(self.locals.len());
        let mut locals = self.locals[..end].to_vec();
        for param in &self.sig.params {
            locals[param.local_id.0].is_mut = false;
        }
        locals
    }

    fn function(
        &mut self,
        name: String,
        mut value: MirExpr,
        ty: Ty,
        locals: Vec<LocalInfo>,
        extra: &[LocalId],
    ) -> ClauseFn {
        let used = read_locals(&mut value);
        let mut params: Vec<HirParam> = self
            .sig
            .params
            .iter()
            .filter(|p| used.contains(&p.local_id))
            .map(|p| HirParam {
                is_mut: false,
                is_self: false,
                has_default: false,
                ..p.clone()
            })
            .collect();
        let declared = params.iter().map(|p| p.local_id).collect();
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
        let id = FnId(self.first_id + self.out.len());
        let generics = |own: &[String]| self.impl_generics.iter().chain(own).cloned().collect();
        self.out.push(ClauseBody {
            sig: FnSig {
                id,
                is_pub: false,
                is_async: false,
                name,
                generic_params: generics(&self.sig.generic_params),
                generic_bounds: self.sig.generic_bounds.clone(),
                params,
                return_type: ty.clone(),
                contract_texts: Vec::new(),
                inline_hint: false,
                contract_blocker: None,
                span: value.span,
            },
            locals,
            body: MirBlock {
                stmts: Vec::new(),
                ty: ty.clone(),
                span: value.span,
                tail_expr: Some(Box::new(value)),
                ends_return: false,
            },
        });
        ClauseFn {
            id,
            params: declared,
            ty,
        }
    }
}

fn clause_local(id: LocalId, name: String, ty: &Ty, span: ByteSpan) -> LocalInfo {
    LocalInfo {
        id,
        name,
        is_mut: false,
        ty: ty.clone(),
        decl_span: span,
        origin: avocet_hir::BindingOrigin::Let {
            insert_mut_at: span.start,
        },
        borrowed: false,
        inline_arg: false,
    }
}

fn visit_expr(expr: &mut MirExpr, visit: &mut dyn FnMut(&mut MirExpr)) {
    crate::cross_module::walk_expr(expr, visit);
}

fn read_locals(expr: &mut MirExpr) -> HashSet<LocalId> {
    let mut used = HashSet::new();
    visit_expr(expr, &mut |expr| {
        if let MirExprKind::Local(id) = &expr.kind {
            used.insert(*id);
        }
    });
    used
}

/// The pairs of lists for which `expr` states `a.len == b.len`.
fn equal_list_lengths(expr: &HirExpr, out: &mut Vec<(LocalId, LocalId)>) {
    let list = |side: &HirExpr| match &side.kind {
        HirExprKind::Field { base, field, .. } if field == "len" => match base.kind {
            HirExprKind::Local(id) => Some(id),
            _ => None,
        },
        _ => None,
    };
    if let HirExprKind::Binary { op, left, right } = &expr.kind {
        match op {
            BinaryOp::Eq => out.extend(list(left).zip(list(right))),
            BinaryOp::And => {
                equal_list_lengths(left, out);
                equal_list_lengths(right, out);
            }
            _ => {}
        }
    }
}
