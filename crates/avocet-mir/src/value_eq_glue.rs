//! Concrete equality functions generated from `ValueEqPlan`s (DESIGN-FE-003).
//!
//! Every `==`/`!=` whose concrete plan is not a scalar or identity comparison becomes a call to
//! one generated function per compared type, `__eq$<type>$<hash>(a: T, b: T) -> bool`. Its body
//! is ordinary tree MIR (field reads, borrowed element and payload bindings, `match`, `while`)
//! built from the plan node of `T`: a scalar child is compared with `Binary(Eq)`, any other
//! child calls its own function. The CFG builder and every backend then lower it like user code,
//! so no backend implements structural comparison itself.

use std::collections::{BTreeMap, HashMap};

use avocet_diag::{ByteSpan, SourceFile};
use avocet_hir::{
    BindingOrigin, FnId, FnSig, HirEnum, HirEnumVariantKind, HirExpr, HirExprKind, HirParam,
    HirPattern, HirPatternKind, HirStruct, LocalId, LocalInfo, Ty, ValueEqKind, ValueEqPlan,
    ValueEqPlanId,
};
use avocet_parser::{AssignOp, BinaryOp, UnaryOp};

use crate::cfg::{MirCfgBody, MirInst, MirOperand, MirPlace, MirRvalue};
use crate::cfg_builder::CfgLoweringContext;
use crate::mir::{
    MirBlock, MirCallArg, MirCallee, MirExpr, MirExprKind, MirFn, MirMatchArm, MirProgram, MirStmt,
};

/// How a comparison of one plan node is lowered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EqLowering {
    /// A primitive comparison the backends implement: scalars and `Id<T>` identities.
    Scalar,
    /// A call to the generated equality function of the compared type.
    Function,
}

pub fn eq_lowering(plan: &ValueEqPlan, id: ValueEqPlanId) -> EqLowering {
    if avocet_hir::has_primitive_equality(&plan.node(id).ty) {
        EqLowering::Scalar
    } else {
        EqLowering::Function
    }
}

/// The name of the generated equality function of `ty`. It depends on `ty` alone, so every
/// module and every build name the same type's function the same way. The readable part is
/// not injective (`mangle_ty`), so a hash of the full type text keeps names unique.
pub fn eq_function_name(ty: &Ty) -> String {
    let text = ty.to_string();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("__eq${}${hash:016x}", crate::monomorph::mangle_ty(ty))
}

/// Calls `visit` with the compared type of every `==`/`!=` in the contract expression `expr`
/// that compares through a generated equality function. Contracts stay HIR expressions that
/// backends evaluate around the body, so they call the same functions as the body does.
/// `visit` receives the compared type and the span of the comparison.
pub fn visit_contract_equalities(expr: &HirExpr, visit: &mut dyn FnMut(&Ty, ByteSpan)) {
    match &expr.kind {
        HirExprKind::Binary { op, left, right } => {
            if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
                && !matches!(left.kind, HirExprKind::NoneLit)
                && !matches!(right.kind, HirExprKind::NoneLit)
                && !avocet_hir::has_primitive_equality(&left.ty)
            {
                visit(&left.ty, expr.span);
            }
            visit_contract_equalities(left, visit);
            visit_contract_equalities(right, visit);
        }
        HirExprKind::Unary { operand, .. } | HirExprKind::Try(operand) => {
            visit_contract_equalities(operand, visit)
        }
        HirExprKind::Old { inner, .. } => visit_contract_equalities(inner, visit),
        HirExprKind::Field { base, .. } => visit_contract_equalities(base, visit),
        HirExprKind::Call { args, .. } => {
            for arg in args {
                visit_contract_equalities(arg, visit);
            }
        }
        HirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            visit_contract_equalities(condition, visit);
            if let Some(tail) = &then_branch.tail_expr {
                visit_contract_equalities(tail, visit);
            }
            if let Some(other) = else_branch {
                visit_contract_equalities(other, visit);
            }
        }
        _ => {}
    }
}

/// The generated value equality functions the Map comparisons (`Binary` `==`/`!=` on Maps)
/// of `cfg` call: a Map comparison is lowered by the backend, so its callee does not appear
/// as a `Call` instruction.
pub fn map_equality_callees(cfg: &MirCfgBody) -> Vec<String> {
    let local_ty = |place: &MirPlace| match place {
        MirPlace::Local { id, .. } => cfg
            .locals
            .iter()
            .find(|local| local.id == *id)
            .map(|local| &local.ty)
            .or_else(|| cfg.params.iter().find(|p| p.local == *id).map(|p| &p.ty)),
        MirPlace::Temp(id) => cfg.temps.iter().find(|t| t.id == *id).map(|t| &t.ty),
        _ => None,
    };
    let mut callees = Vec::new();
    for inst in cfg.blocks.iter().flat_map(|block| &block.insts) {
        let (MirInst::Assign {
            rvalue:
                MirRvalue::Binary {
                    op: BinaryOp::Eq | BinaryOp::Ne,
                    left: MirOperand::Place(place),
                    ..
                },
            ..
        }
        | MirInst::Eval {
            rvalue:
                MirRvalue::Binary {
                    op: BinaryOp::Eq | BinaryOp::Ne,
                    left: MirOperand::Place(place),
                    ..
                },
            ..
        }) = inst
        else {
            continue;
        };
        if let Some(Ty::Map { value, .. }) = local_ty(place)
            && !avocet_hir::has_primitive_equality(value)
        {
            let name = eq_function_name(value);
            if !callees.contains(&name) {
                callees.push(name);
            }
        }
    }
    callees
}

/// Whether `name` is a generated equality function.
pub fn is_eq_function(name: &str) -> bool {
    name.starts_with("__eq$")
}

/// Adds the equality function of every type compared in `program`, and of the types those
/// functions compare in turn, with its CFG body.
pub(crate) fn run_value_eq_glue_pass(source: &SourceFile, program: &mut MirProgram) {
    let mut structs = program.structs.clone();
    structs.extend(program.imported_structs.iter().cloned());
    let mut enums = program.enums.clone();
    enums.extend(program.imported_enums.iter().cloned());

    let mut roots: BTreeMap<String, Ty> = BTreeMap::new();
    let mut request = |plan: &ValueEqPlan| {
        if eq_lowering(plan, plan.root) == EqLowering::Function {
            let ty = plan.node(plan.root).ty.clone();
            roots.entry(eq_function_name(&ty)).or_insert(ty);
        }
    };
    let bodies = program
        .functions
        .iter()
        .map(|f| &f.body)
        .chain(
            program
                .impls
                .iter()
                .flat_map(|i| i.methods.iter().map(|m| &m.body)),
        )
        .chain(program.tests.iter().map(|t| &t.body));
    for body in bodies {
        crate::ffi_safety::visit_block_exprs(body, &mut |expr| {
            if let MirExprKind::Binary {
                op: BinaryOp::Eq | BinaryOp::Ne,
                value_eq_plan: Some(plan),
                ..
            } = &expr.kind
            {
                request(plan);
            }
        });
    }
    let contracts = program
        .functions
        .iter()
        .chain(program.impls.iter().flat_map(|i| i.methods.iter()))
        .flat_map(|f| f.contracts.iter());
    for contract in contracts {
        visit_contract_equalities(&contract.condition, &mut |ty, _| {
            // A generic template's contract compares a type parameter; its instances are
            // compiled with concrete types, so only a type with a valid plan is requested.
            if ValueEqPlan::build(ty, &structs, &enums)
                .is_ok_and(|plan| plan.validate_current_lowering().is_ok())
            {
                roots
                    .entry(eq_function_name(ty))
                    .or_insert_with(|| ty.clone());
            }
        });
    }
    if roots.is_empty() {
        return;
    }

    let existing: HashMap<String, usize> = program
        .functions
        .iter()
        .enumerate()
        .map(|(index, f)| (f.sig.name.clone(), index))
        .collect();
    let mut generator = Generator {
        structs: &structs,
        enums: &enums,
        ids: BTreeMap::new(),
        pending: Vec::new(),
        next_id: program.functions.len(),
    };
    for (name, ty) in roots {
        if !existing.contains_key(&name) {
            generator.function_id(&ty);
        }
    }
    let mut generated = Vec::new();
    while let Some(ty) = generator.pending.pop() {
        generated.push(generator.build(&ty));
    }
    generated.sort_by_key(|(sig, _, _)| sig.id.0);

    let fn_sigs: Vec<FnSig> = program
        .functions
        .iter()
        .map(|f| f.sig.clone())
        .chain(generated.iter().map(|(sig, _, _)| sig.clone()))
        .collect();
    let ctx = CfgLoweringContext::new(
        source,
        &fn_sigs,
        &program.structs,
        &program.enums,
        (&program.imported_structs, &program.imported_enums),
    );
    let functions: Vec<MirFn> = generated
        .into_iter()
        .map(|(sig, locals, body)| MirFn {
            cfg: ctx.build_fn_cfg(sig.name.clone(), &sig, &locals, &[], &body),
            sig,
            locals,
            contracts: Vec::new(),
            body,
            async_sm: None,
        })
        .collect();
    program.functions.extend(functions);
}

struct Generator<'a> {
    structs: &'a [HirStruct],
    enums: &'a [HirEnum],
    /// Function name → function ID, for every requested type.
    ids: BTreeMap<String, FnId>,
    pending: Vec<Ty>,
    next_id: usize,
}

impl Generator<'_> {
    fn function_id(&mut self, ty: &Ty) -> FnId {
        let name = eq_function_name(ty);
        if let Some(id) = self.ids.get(&name) {
            return *id;
        }
        let id = FnId(self.next_id);
        self.next_id += 1;
        self.ids.insert(name, id);
        self.pending.push(ty.clone());
        id
    }

    fn build(&mut self, ty: &Ty) -> (FnSig, Vec<LocalInfo>, MirBlock) {
        let name = eq_function_name(ty);
        let id = self.ids[&name];
        let plan = ValueEqPlan::build(ty, self.structs, self.enums)
            .expect("a compared type has a validated equality plan");
        let mut body = BodyBuilder {
            generator: self,
            plan: &plan,
            locals: Vec::new(),
        };
        let a = body.local("a", ty.clone(), false, false, true);
        let b = body.local("b", ty.clone(), false, false, true);
        let block = body.compare_root(plan.root, a, b);
        let locals = body.locals;
        let param = |local: &LocalInfo| HirParam {
            local_id: local.id,
            name: local.name.clone(),
            is_mut: false,
            is_self: false,
            ty: local.ty.clone(),
            has_default: false,
            span: SPAN,
            insert_mut_at: 0,
        };
        (
            FnSig {
                id,
                is_pub: false,
                is_async: false,
                name,
                generic_params: Vec::new(),
                generic_bounds: Vec::new(),
                params: vec![param(&locals[0]), param(&locals[1])],
                return_type: Ty::Bool,
                contract_texts: Vec::new(),
                inline_hint: true,
                span: SPAN,
            },
            locals,
            block,
        )
    }
}

const SPAN: ByteSpan = ByteSpan::new(0, 0);

struct BodyBuilder<'g, 'a> {
    generator: &'g mut Generator<'a>,
    plan: &'g ValueEqPlan,
    locals: Vec<LocalInfo>,
}

impl BodyBuilder<'_, '_> {
    /// A new local. `borrowed` marks a read-only binding of a part of a parameter, which the
    /// parameter keeps alive for the whole call: it owns no reference (RFC-0011).
    fn local(&mut self, name: &str, ty: Ty, is_mut: bool, borrowed: bool, param: bool) -> LocalId {
        let id = LocalId(self.locals.len());
        self.locals.push(LocalInfo {
            id,
            name: format!("{name}{}", id.0),
            is_mut,
            ty,
            decl_span: SPAN,
            origin: if param {
                BindingOrigin::Param { insert_mut_at: 0 }
            } else {
                BindingOrigin::Let { insert_mut_at: 0 }
            },
            borrowed,
            inline_arg: false,
        });
        id
    }

    fn ty(&self, id: ValueEqPlanId) -> Ty {
        self.plan.node(id).ty.clone()
    }

    /// The body of the function of the plan root: a block whose value is the comparison.
    fn compare_root(&mut self, id: ValueEqPlanId, a: LocalId, b: LocalId) -> MirBlock {
        let ty = self.ty(id);
        let (left, right) = (local(a, &ty), local(b, &ty));
        match self.plan.node(id).kind.clone() {
            ValueEqKind::RecordEq { fields } => {
                let edges = self.plan.self_recursive_fields(id);
                if !edges.is_empty() {
                    return self.recursive_record(&fields, &edges, a, b, &ty);
                }
                block(Vec::new(), Some(self.fields(&left, &right, &fields)))
            }
            ValueEqKind::TupleEq { elements } => {
                let parts = elements
                    .into_iter()
                    .enumerate()
                    .map(|(index, child)| (index.to_string(), child))
                    .collect::<Vec<_>>();
                block(Vec::new(), Some(self.fields(&left, &right, &parts)))
            }
            ValueEqKind::VariantEq { variants } => {
                block(Vec::new(), Some(self.variants(&ty, &variants, left, right)))
            }
            ValueEqKind::SequenceEq { element } => self.sequence(element, a, b, &ty),
            ValueEqKind::MapEq { value, .. } => {
                // The Map comparison primitive itself: the backend iterates one Map, looks each
                // key up in the other, and compares the values with a scalar comparison or the
                // value type's own function, requested here.
                if eq_lowering(self.plan, value) == EqLowering::Function {
                    self.generator.function_id(&self.ty(value));
                }
                block(Vec::new(), Some(binary_eq(left, right, None)))
            }
            ValueEqKind::ScalarEq | ValueEqKind::IdentityEq => {
                block(Vec::new(), Some(binary_eq(left, right, None)))
            }
        }
    }

    /// `left == right` for the plan node `id`, as a scalar comparison, the inline field
    /// comparisons of a small aggregate, or a call.
    fn compare(&mut self, id: ValueEqPlanId, left: MirExpr, right: MirExpr) -> MirExpr {
        let ty = self.ty(id);
        if eq_lowering(self.plan, id) == EqLowering::Scalar {
            if ty == Ty::Unit {
                return bool_lit(true);
            }
            let plan = ValueEqPlan::build(&ty, self.generator.structs, self.generator.enums).ok();
            return binary_eq(left, right, plan);
        }
        if let Some(parts) = self.inline_parts(id) {
            return self.fields(&left, &right, &parts);
        }
        let callee = self.generator.function_id(&ty);
        MirExpr {
            kind: MirExprKind::Call {
                callee: MirCallee::Function(callee),
                args: [left, right]
                    .into_iter()
                    .map(|expr| MirCallArg {
                        expr,
                        pass_by_mut: false,
                        span: SPAN,
                    })
                    .collect(),
            },
            ty: Ty::Bool,
            span: SPAN,
        }
    }

    /// The named parts of the Record or Tuple node `id` when its comparison is a few field
    /// reads and primitive comparisons, which every caller compares inline instead of calling
    /// its function: Cranelift does not inline calls, and the parts need no bindings.
    fn inline_parts(&self, id: ValueEqPlanId) -> Option<Vec<(String, ValueEqPlanId)>> {
        const MAX_INLINE_PARTS: usize = 8;
        let parts: Vec<(String, ValueEqPlanId)> = match &self.plan.node(id).kind {
            ValueEqKind::RecordEq { fields } => fields.clone(),
            ValueEqKind::TupleEq { elements } => elements
                .iter()
                .enumerate()
                .map(|(index, child)| (index.to_string(), *child))
                .collect(),
            _ => return None,
        };
        (parts.len() <= MAX_INLINE_PARTS
            && parts
                .iter()
                .all(|(_, child)| eq_lowering(self.plan, *child) == EqLowering::Scalar))
        .then_some(parts)
    }

    /// The conjunction, in declaration order, of the named parts of two aggregates.
    fn fields(
        &mut self,
        left: &MirExpr,
        right: &MirExpr,
        parts: &[(String, ValueEqPlanId)],
    ) -> MirExpr {
        let mut result: Option<MirExpr> = None;
        for (name, child) in parts {
            let ty = self.ty(*child);
            let equal = self.compare(*child, field(left, name, &ty), field(right, name, &ty));
            if matches!(equal.kind, MirExprKind::BoolLit(true)) {
                continue;
            }
            result = Some(match result {
                Some(prior) => and(prior, equal),
                None => equal,
            });
        }
        result.unwrap_or_else(|| bool_lit(true))
    }

    /// `match left { V(x..) => match right { V(y..) => x.. == y.., _ => false }, .. }`: the tags
    /// decide first and only the payloads of the matching variant are read.
    fn variants(
        &mut self,
        ty: &Ty,
        variants: &[(String, Vec<ValueEqPlanId>)],
        left: MirExpr,
        right: MirExpr,
    ) -> MirExpr {
        let mut arms = Vec::with_capacity(variants.len());
        for (index, (_, fields)) in variants.iter().enumerate() {
            let xs: Vec<LocalId> = fields
                .iter()
                .map(|child| self.local("x", self.ty(*child), false, true, false))
                .collect();
            let ys: Vec<LocalId> = fields
                .iter()
                .map(|child| self.local("y", self.ty(*child), false, true, false))
                .collect();
            let parts: Vec<_> = fields
                .iter()
                .zip(xs.iter().zip(&ys))
                .map(|(child, (x, y))| {
                    let child_ty = self.ty(*child);
                    (*child, local(*x, &child_ty), local(*y, &child_ty))
                })
                .collect();
            let mut equal: Option<MirExpr> = None;
            for (child, x, y) in parts {
                let part = self.compare(child, x, y);
                if matches!(part.kind, MirExprKind::BoolLit(true)) {
                    continue;
                }
                equal = Some(match equal {
                    Some(prior) => and(prior, part),
                    None => part,
                });
            }
            let equal = equal.unwrap_or_else(|| bool_lit(true));
            let inner = match_expr(
                right.clone(),
                vec![
                    arm(self.variant_pattern(ty, index, &ys), equal),
                    arm(wildcard(ty), bool_lit(false)),
                ],
            );
            arms.push(arm(self.variant_pattern(ty, index, &xs), inner));
        }
        match_expr(left, arms)
    }

    fn variant_pattern(&self, ty: &Ty, index: usize, bindings: &[LocalId]) -> HirPattern {
        let binding = |slot: usize| {
            let id = bindings[slot];
            HirPattern {
                kind: HirPatternKind::Binding(id),
                ty: self.locals[id.0].ty.clone(),
                span: SPAN,
            }
        };
        let kind = match ty {
            Ty::Optional(_) if index == 0 => HirPatternKind::NoneLit,
            Ty::Optional(_) => HirPatternKind::Some(Box::new(binding(0))),
            Ty::Result { .. } if index == 0 => HirPatternKind::Ok(Box::new(binding(0))),
            Ty::Result { .. } => HirPatternKind::Err(Box::new(binding(0))),
            Ty::Named { name, .. } => {
                let (enum_id, def) = self
                    .generator
                    .enums
                    .iter()
                    .enumerate()
                    .find(|(_, def)| def.name == *name)
                    .map(|(_, def)| (Some(def.id), def))
                    .expect("an enum plan names a known enum");
                let variant = &def.variants[index];
                match &variant.kind {
                    HirEnumVariantKind::Struct(fields) => HirPatternKind::StructVariant {
                        enum_id,
                        enum_name: name.clone(),
                        variant: variant.name.clone(),
                        fields: fields
                            .iter()
                            .enumerate()
                            .map(|(slot, field)| (field.name.clone(), binding(slot)))
                            .collect(),
                    },
                    HirEnumVariantKind::Unit | HirEnumVariantKind::Tuple(_) => {
                        HirPatternKind::EnumVariant {
                            enum_id,
                            enum_name: name.clone(),
                            variant: variant.name.clone(),
                            args: (0..bindings.len()).map(binding).collect(),
                        }
                    }
                }
            }
            _ => unreachable!("a variant plan compares an Optional, a Result or an enum"),
        };
        HirPattern {
            kind,
            ty: ty.clone(),
            span: SPAN,
        }
    }

    /// A Record `T` with `T?` fields of its own type (RFC-0019 runtime recursion). The pair of
    /// values being compared is held by two borrowed cursors, which the values of `a` and `b`
    /// keep alive: each step compares the other fields, checks that both sides of every
    /// recursive field are `none` or `Some`, follows the first such field by moving the
    /// cursors, and defers the pairs of the other fields to an explicit work stack. The native
    /// stack therefore does not grow with the value depth, and a Record with one recursive
    /// field (a linked list) needs no stack at all.
    ///
    /// The work stack is one List that holds the two values of a pair next to each other. Its
    /// elements are borrowed references of the type `ffi.Ptr<T>`, which every backend
    /// represents as the Record's own pointer and Perceus does not count, so a comparison
    /// changes no reference count.
    fn recursive_record(
        &mut self,
        fields: &[(String, ValueEqPlanId)],
        edges: &[usize],
        a: LocalId,
        b: LocalId,
        ty: &Ty,
    ) -> MirBlock {
        let reference = Ty::Named {
            name: avocet_ffi::FFI_PTR.to_string(),
            args: vec![ty.clone()],
        };
        let list_ty = Ty::List(Box::new(reference.clone()));
        let x = self.local("x", ty.clone(), true, true, false);
        let y = self.local("y", ty.clone(), true, true, false);
        let stack = (edges.len() > 1).then(|| {
            (
                self.local("stack", list_ty.clone(), true, false, false),
                self.local("top", Ty::I64, true, false, false),
                self.local("next", Ty::I64, true, false, false),
            )
        });
        let (cx, cy) = (local(x, ty), local(y, ty));
        let others: Vec<_> = fields
            .iter()
            .enumerate()
            .filter(|(index, _)| !edges.contains(index))
            .map(|(_, part)| part.clone())
            .collect();
        let mut step = Vec::new();
        let equal = self.fields(&cx, &cy, &others);
        if !matches!(equal.kind, MirExprKind::BoolLit(true)) {
            step.push(return_false_unless(equal));
        }
        // The deferred fields first, so that the cursors move only after every field of the
        // current pair has been read.
        for &edge in edges.iter().skip(1).rev() {
            let (p, q) = (self.edge_binding("p", ty), self.edge_binding("q", ty));
            let (pairs, top, next) = stack.expect("several recursive fields use the work stack");
            let top_value = || local(top, &Ty::I64);
            let slot = |at| index(pairs, at, &list_ty, &reference);
            let (pr, qr) = (
                self.edge_binding("pr", &reference),
                self.edge_binding("qr", &reference),
            );
            let push = block(
                vec![
                    let_(pr, local(p, ty)),
                    let_(qr, local(q, ty)),
                    MirStmt::Expr(if_else(
                        binary(
                            BinaryOp::Lt,
                            top_value(),
                            field(&local(pairs, &list_ty), "len", &Ty::I64),
                            Ty::Bool,
                        ),
                        block(
                            vec![
                                assign(slot(top), local(pr, &reference)),
                                assign(local(next, &Ty::I64), plus(top_value(), 1)),
                                assign(slot(next), local(qr, &reference)),
                            ],
                            None,
                        ),
                        Some(block(
                            vec![
                                MirStmt::Expr(push_call(pairs, &list_ty, local(pr, &reference))),
                                MirStmt::Expr(push_call(pairs, &list_ty, local(qr, &reference))),
                            ],
                            None,
                        )),
                    )),
                    assign(top_value(), plus(top_value(), 2)),
                ],
                None,
            );
            step.push(MirStmt::Expr(self.edge_match(
                &fields[edge].0,
                x,
                y,
                (p, q),
                ty,
                push,
                block(Vec::new(), None),
            )));
        }
        let (p, q) = (self.edge_binding("p", ty), self.edge_binding("q", ty));
        let follow = block(
            vec![
                assign(cx.clone(), local(p, ty)),
                assign(cy.clone(), local(q, ty)),
            ],
            None,
        );
        let exhausted = match stack {
            None => block(vec![return_bool(true)], None),
            Some((pairs, top, next)) => block(
                vec![
                    MirStmt::Expr(if_else(
                        binary(BinaryOp::Eq, local(top, &Ty::I64), int_lit(0), Ty::Bool),
                        block(vec![return_bool(true)], None),
                        None,
                    )),
                    assign(
                        local(top, &Ty::I64),
                        binary(BinaryOp::Sub, local(top, &Ty::I64), int_lit(2), Ty::I64),
                    ),
                    assign(local(next, &Ty::I64), plus(local(top, &Ty::I64), 1)),
                    assign(cx.clone(), index(pairs, top, &list_ty, &reference)),
                    assign(cy.clone(), index(pairs, next, &list_ty, &reference)),
                ],
                None,
            ),
        };
        step.push(MirStmt::Expr(self.edge_match(
            &fields[edges[0]].0,
            x,
            y,
            (p, q),
            ty,
            follow,
            exhausted,
        )));

        let mut stmts = vec![let_(x, local(a, ty)), let_(y, local(b, ty))];
        if let Some((pairs, top, next)) = stack {
            stmts.push(let_(pairs, list_lit(&list_ty)));
            stmts.push(let_(top, int_lit(0)));
            stmts.push(let_(next, int_lit(0)));
        }
        stmts.push(MirStmt::While {
            condition: bool_lit(true),
            body: block(step, None),
            span: SPAN,
        });
        block(stmts, Some(bool_lit(true)))
    }

    /// A borrowed binding of the payload of a recursive field.
    fn edge_binding(&mut self, name: &str, ty: &Ty) -> LocalId {
        self.local(name, ty.clone(), false, true, false)
    }

    /// `match x.f { Some(p) => match y.f { Some(q) => both, _ => return false },
    /// none => match y.f { none => neither, _ => return false } }`.
    #[allow(clippy::too_many_arguments)]
    fn edge_match(
        &mut self,
        name: &str,
        x: LocalId,
        y: LocalId,
        (p, q): (LocalId, LocalId),
        ty: &Ty,
        both: MirBlock,
        neither: MirBlock,
    ) -> MirExpr {
        let optional = Ty::Optional(Box::new(ty.clone()));
        let read = |cursor: LocalId| field(&local(cursor, ty), name, &optional);
        let some = |binding: LocalId| HirPattern {
            kind: HirPatternKind::Some(Box::new(HirPattern {
                kind: HirPatternKind::Binding(binding),
                ty: ty.clone(),
                span: SPAN,
            })),
            ty: optional.clone(),
            span: SPAN,
        };
        let none = HirPattern {
            kind: HirPatternKind::NoneLit,
            ty: optional.clone(),
            span: SPAN,
        };
        let mismatch = || unit_arm(wildcard(&optional), block(vec![return_bool(false)], None));
        unit_match(
            read(x),
            vec![
                unit_arm(
                    some(p),
                    block(
                        vec![MirStmt::Expr(unit_match(
                            read(y),
                            vec![unit_arm(some(q), both), mismatch()],
                        ))],
                        None,
                    ),
                ),
                unit_arm(
                    none.clone(),
                    block(
                        vec![MirStmt::Expr(unit_match(
                            read(y),
                            vec![unit_arm(none, neither), mismatch()],
                        ))],
                        None,
                    ),
                ),
            ],
        )
    }

    /// Lengths first, then each index in order with borrowed element bindings.
    fn sequence(&mut self, element: ValueEqPlanId, a: LocalId, b: LocalId, ty: &Ty) -> MirBlock {
        let element_ty = self.ty(element);
        let n = self.local("n", Ty::I64, false, false, false);
        let i = self.local("i", Ty::I64, true, false, false);
        let x = self.local("x", element_ty.clone(), false, true, false);
        let y = self.local("y", element_ty.clone(), false, true, false);
        let len = |list: LocalId| field(&local(list, ty), "len", &Ty::I64);
        let index = |list: LocalId| MirExpr {
            kind: MirExprKind::Index {
                base: Box::new(local(list, ty)),
                index: Box::new(local(i, &Ty::I64)),
            },
            ty: element_ty.clone(),
            span: SPAN,
        };
        let equal = self.compare(element, local(x, &element_ty), local(y, &element_ty));
        let loop_body = block(
            vec![
                MirStmt::Let {
                    local_id: x,
                    value: index(a),
                    span: SPAN,
                },
                MirStmt::Let {
                    local_id: y,
                    value: index(b),
                    span: SPAN,
                },
                return_false_unless(equal),
                MirStmt::Assign {
                    target: local(i, &Ty::I64),
                    op: AssignOp::Assign,
                    value: binary(BinaryOp::Add, local(i, &Ty::I64), int_lit(1), Ty::I64),
                    span: SPAN,
                },
            ],
            None,
        );
        let mut stmts = vec![
            MirStmt::Let {
                local_id: n,
                value: len(a),
                span: SPAN,
            },
            return_false_unless(binary(BinaryOp::Eq, local(n, &Ty::I64), len(b), Ty::Bool)),
            MirStmt::Let {
                local_id: i,
                value: int_lit(0),
                span: SPAN,
            },
        ];
        stmts.push(MirStmt::While {
            condition: binary(
                BinaryOp::Lt,
                local(i, &Ty::I64),
                local(n, &Ty::I64),
                Ty::Bool,
            ),
            body: MirBlock {
                ty: Ty::Unit,
                ..loop_body
            },
            span: SPAN,
        });
        block(stmts, Some(bool_lit(true)))
    }
}

fn block(stmts: Vec<MirStmt>, tail: Option<MirExpr>) -> MirBlock {
    MirBlock {
        stmts,
        ty: tail.as_ref().map_or(Ty::Unit, |e| e.ty.clone()),
        tail_expr: tail.map(Box::new),
        span: SPAN,
    }
}

fn local(id: LocalId, ty: &Ty) -> MirExpr {
    MirExpr {
        kind: MirExprKind::Local(id),
        ty: ty.clone(),
        span: SPAN,
    }
}

fn field(base: &MirExpr, name: &str, ty: &Ty) -> MirExpr {
    MirExpr {
        kind: MirExprKind::Field {
            base: Box::new(base.clone()),
            field: name.to_string(),
        },
        ty: ty.clone(),
        span: SPAN,
    }
}

fn bool_lit(value: bool) -> MirExpr {
    MirExpr {
        kind: MirExprKind::BoolLit(value),
        ty: Ty::Bool,
        span: SPAN,
    }
}

fn int_lit(value: i64) -> MirExpr {
    MirExpr {
        kind: MirExprKind::IntLit(value.to_string()),
        ty: Ty::I64,
        span: SPAN,
    }
}

fn binary(op: BinaryOp, left: MirExpr, right: MirExpr, ty: Ty) -> MirExpr {
    MirExpr {
        kind: MirExprKind::Binary {
            op,
            left: Box::new(left),
            right: Box::new(right),
            value_eq_plan: None,
            value_eq_requirement: None,
        },
        ty,
        span: SPAN,
    }
}

fn binary_eq(left: MirExpr, right: MirExpr, plan: Option<ValueEqPlan>) -> MirExpr {
    let mut expr = binary(BinaryOp::Eq, left, right, Ty::Bool);
    if let MirExprKind::Binary { value_eq_plan, .. } = &mut expr.kind {
        *value_eq_plan = plan;
    }
    expr
}

fn and(left: MirExpr, right: MirExpr) -> MirExpr {
    binary(BinaryOp::And, left, right, Ty::Bool)
}

fn return_false_unless(condition: MirExpr) -> MirStmt {
    MirStmt::Expr(MirExpr {
        kind: MirExprKind::If {
            condition: Box::new(MirExpr {
                kind: MirExprKind::Unary {
                    op: UnaryOp::Not,
                    operand: Box::new(condition),
                },
                ty: Ty::Bool,
                span: SPAN,
            }),
            then_branch: block(
                vec![MirStmt::Return {
                    value: Some(bool_lit(false)),
                    span: SPAN,
                }],
                None,
            ),
            else_branch: None,
        },
        ty: Ty::Unit,
        span: SPAN,
    })
}

fn let_(local_id: LocalId, value: MirExpr) -> MirStmt {
    MirStmt::Let {
        local_id,
        value,
        span: SPAN,
    }
}

fn assign(target: MirExpr, value: MirExpr) -> MirStmt {
    MirStmt::Assign {
        target,
        op: AssignOp::Assign,
        value,
        span: SPAN,
    }
}

fn return_bool(value: bool) -> MirStmt {
    MirStmt::Return {
        value: Some(bool_lit(value)),
        span: SPAN,
    }
}

fn plus(value: MirExpr, offset: i64) -> MirExpr {
    binary(BinaryOp::Add, value, int_lit(offset), Ty::I64)
}

fn index(list: LocalId, at: LocalId, list_ty: &Ty, element_ty: &Ty) -> MirExpr {
    MirExpr {
        kind: MirExprKind::Index {
            base: Box::new(local(list, list_ty)),
            index: Box::new(local(at, &Ty::I64)),
        },
        ty: element_ty.clone(),
        span: SPAN,
    }
}

fn list_lit(list_ty: &Ty) -> MirExpr {
    MirExpr {
        kind: MirExprKind::ListLit(Vec::new()),
        ty: list_ty.clone(),
        span: SPAN,
    }
}

fn push_call(list: LocalId, list_ty: &Ty, value: MirExpr) -> MirExpr {
    MirExpr {
        kind: MirExprKind::Call {
            callee: MirCallee::Method {
                receiver: Box::new(local(list, list_ty)),
                method: "push".into(),
                // A built-in List method updates its receiver by copy-on-write, as user code
                // `xs.push(v)` does; it is not a `mut self` method.
                is_mut_self: false,
            },
            args: vec![MirCallArg {
                expr: value,
                pass_by_mut: false,
                span: SPAN,
            }],
        },
        ty: Ty::Unit,
        span: SPAN,
    }
}

fn if_else(condition: MirExpr, then_branch: MirBlock, else_branch: Option<MirBlock>) -> MirExpr {
    MirExpr {
        kind: MirExprKind::If {
            condition: Box::new(condition),
            then_branch,
            else_branch: else_branch.map(|branch| {
                Box::new(MirExpr {
                    kind: MirExprKind::Block(branch),
                    ty: Ty::Unit,
                    span: SPAN,
                })
            }),
        },
        ty: Ty::Unit,
        span: SPAN,
    }
}

fn unit_arm(pattern: HirPattern, body: MirBlock) -> MirMatchArm {
    MirMatchArm {
        pattern,
        guard: None,
        body: MirExpr {
            kind: MirExprKind::Block(body),
            ty: Ty::Unit,
            span: SPAN,
        },
        span: SPAN,
    }
}

fn unit_match(scrutinee: MirExpr, arms: Vec<MirMatchArm>) -> MirExpr {
    MirExpr {
        kind: MirExprKind::Match {
            scrutinee: Box::new(scrutinee),
            arms,
        },
        ty: Ty::Unit,
        span: SPAN,
    }
}

fn wildcard(ty: &Ty) -> HirPattern {
    HirPattern {
        kind: HirPatternKind::Wildcard,
        ty: ty.clone(),
        span: SPAN,
    }
}

fn arm(pattern: HirPattern, body: MirExpr) -> MirMatchArm {
    MirMatchArm {
        pattern,
        guard: None,
        body,
        span: SPAN,
    }
}

fn match_expr(scrutinee: MirExpr, arms: Vec<MirMatchArm>) -> MirExpr {
    MirExpr {
        kind: MirExprKind::Match {
            scrutinee: Box::new(scrutinee),
            arms,
        },
        ty: Ty::Bool,
        span: SPAN,
    }
}
