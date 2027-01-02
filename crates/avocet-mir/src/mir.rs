use std::collections::{BTreeMap, BTreeSet};

use crate::async_lower::AsyncStateMachine;
use crate::cfg::MirCfgBody;
use crate::contracts::MirContract;
use crate::inline::InliningStats;
use crate::invariants::InvariantFns;
use crate::promote::{PromoteFnSpec, SpawnBoundaryPromotion};
use avocet_diag::ByteSpan;
use avocet_hir::{
    EnumId, FloatUnaryOp, FnId, FnSig, HirConst, HirEnum, HirLambdaParam, HirPattern, HirStruct,
    HirTrait, HirUse, IterationAccess, IterationAdapterGraph, IterationEffectSummary,
    IterationOrder, LocalId, LocalInfo, StructId, TraitId, Ty,
};
use avocet_parser::{AssignOp, BinaryOp, UnaryOp};
use serde::{Deserialize, Serialize};

/// Mid-level IR program ready for MVS verification and backend code generation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirProgram {
    pub imports: Vec<HirUse>,
    pub consts: Vec<HirConst>,
    pub structs: Vec<HirStruct>,
    pub enums: Vec<HirEnum>,
    pub traits: Vec<HirTrait>,
    pub impls: Vec<MirImpl>,
    pub functions: Vec<MirFn>,
    pub tests: Vec<MirTest>,
    /// Functions that need the originating call site for a runtime diagnostic.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub call_site_required: BTreeSet<String>,
    /// Imported functions that take a hidden call-site parameter.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub call_site_imports: BTreeSet<String>,
    /// Source positions of the call-site constants in this module.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub call_sites: Vec<crate::call_site::CallSite>,
    /// Source files for modules linked into this program (keyed by module name), so
    /// single-program emitters (such as WASM) can resolve multi-module `call_sites`.
    #[serde(skip)]
    pub call_site_sources: BTreeMap<String, crate::cfg::BodySource>,
    /// Compiler-generated `00 -> 01` object-tree atomic RC promotion functions (Week 26).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promote_fns: Vec<PromoteFnSpec>,
    /// Audit table of `s.spawn` / `task.timeout` thread-boundary RC promotions (Week 26).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub spawn_promotions: Vec<SpawnBoundaryPromotion>,
    /// Hot-loop inlining metrics collected during MIR optimization (Week 31).
    #[serde(default)]
    pub inlining_stats: InliningStats,
    /// Structs and enums of imported modules by their qualified names (`module.Type`), as
    /// in `HirProgram`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_structs: Vec<HirStruct>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_enums: Vec<HirEnum>,
    /// Public constants of imported modules by their qualified names (`module.NAME`), as in
    /// `HirProgram`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_consts: Vec<HirConst>,
    /// Imported calls whose owned parameters have been accounted for by Perceus.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub owned_imports: BTreeSet<String>,
    /// The trait methods that functions implement, for calls whose receiver type
    /// monomorphization decides.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub impl_fns: Vec<MirImplFn>,
    /// Concrete generic equality requirements rejected during monomorphization.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub value_eq_errors: Vec<avocet_hir::ValueEqInstantiationError>,
    /// The instances of invariant functions for generic records.
    #[serde(default, skip_serializing_if = "InvariantFns::is_empty")]
    pub invariant_fns: InvariantFns,
}

/// A trait method that a function implements (see [`avocet_hir::ImplFn`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirImplFn {
    /// The method's name in MIR calls.
    pub method: String,
    pub generic_params: Vec<String>,
    pub target_type: Ty,
    /// The module that defines `function`; `None` for this one.
    pub module: Option<String>,
    pub function: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirImpl {
    pub generic_params: Vec<String>,
    pub trait_id: Option<TraitId>,
    pub trait_name: Option<String>,
    pub target_type: Ty,
    pub methods: Vec<MirFn>,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirFn {
    pub sig: FnSig,
    pub locals: Vec<LocalInfo>,
    pub contracts: Vec<MirContract>,
    pub body: MirBlock,
    pub cfg: MirCfgBody,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub async_sm: Option<AsyncStateMachine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirTest {
    pub name: String,
    pub locals: Vec<LocalInfo>,
    pub body: MirBlock,
    pub cfg: MirCfgBody,
    pub span: ByteSpan,
}

impl MirProgram {
    /// Executable functions and methods, excluding generic templates retained for inspection.
    pub fn concrete_functions(&self) -> impl Iterator<Item = &MirFn> {
        self.functions
            .iter()
            .filter(|f| f.sig.generic_params.is_empty())
            .chain(
                self.impls
                    .iter()
                    .filter(|imp| imp.generic_params.is_empty())
                    .flat_map(|imp| imp.methods.iter())
                    .filter(|f| f.sig.generic_params.is_empty()),
            )
    }

    /// Verifies structural well-formedness of every lowered CFG in this program.
    /// The module's source file information, taken from its lowered CFG bodies.
    pub fn source(&self) -> Option<&crate::BodySource> {
        self.functions
            .iter()
            .map(|f| &f.cfg.source)
            .chain(
                self.impls
                    .iter()
                    .flat_map(|imp| imp.methods.iter().map(|m| &m.cfg.source)),
            )
            .chain(self.tests.iter().map(|t| &t.cfg.source))
            .find(|src| src.file_name().is_some())
    }

    pub fn verify_cfgs(&self) -> Result<(), String> {
        for f in &self.functions {
            f.cfg.verify()?;
        }
        for imp in &self.impls {
            for m in &imp.methods {
                m.cfg.verify()?;
            }
        }
        for t in &self.tests {
            t.cfg.verify()?;
        }
        Ok(())
    }

    /// Formats all CFG MIR bodies (functions, impl methods, and inline tests)
    /// into a deterministic textual MIR graph dump.
    pub fn dump_cfg(&self) -> String {
        let mut parts = Vec::new();
        for f in &self.functions {
            parts.push(f.cfg.dump());
        }
        for imp in &self.impls {
            for m in &imp.methods {
                parts.push(m.cfg.dump());
            }
        }
        for t in &self.tests {
            parts.push(t.cfg.dump());
        }
        parts.join("\n\n")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirBlock {
    pub stmts: Vec<MirStmt>,
    pub tail_expr: Option<Box<MirExpr>>,
    pub ty: Ty,
    pub span: ByteSpan,
    /// The body of a closure expanded in place that contains a `return`: a `return` in it, but
    /// not one in a nested block of this kind, ends this block with the returned value.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ends_return: bool,
}

impl MirBlock {
    /// Whether a `return` in this block, at any depth, leaves the function. One in the body of a
    /// closure expanded in place ends that body instead.
    pub(crate) fn leaves_function(&self) -> bool {
        !self.ends_return
            && (self.stmts.iter().any(MirStmt::leaves_function)
                || self
                    .tail_expr
                    .as_deref()
                    .is_some_and(MirExpr::leaves_function))
    }
}

impl MirStmt {
    pub(crate) fn leaves_function(&self) -> bool {
        match self {
            Self::Return { .. } => true,
            Self::Let { value, .. } | Self::Defer { body: value, .. } | Self::Expr(value) => {
                value.leaves_function()
            }
            Self::Assign { target, value, .. } => {
                target.leaves_function() || value.leaves_function()
            }
            Self::Assert {
                condition, message, ..
            } => {
                condition.leaves_function()
                    || message.as_ref().is_some_and(MirExpr::leaves_function)
            }
            Self::While {
                condition, body, ..
            } => condition.leaves_function() || body.leaves_function(),
            Self::For { plan, body, .. } => {
                let mut leaves = body.leaves_function();
                plan.visit_exprs(|expr| leaves |= expr.leaves_function());
                leaves
            }
            Self::Const(_) => false,
        }
    }
}

impl MirExpr {
    pub(crate) fn leaves_function(&self) -> bool {
        match &self.kind {
            // Its `return` ends the async block.
            MirExprKind::AsyncBlock(_) => false,
            MirExprKind::Block(block) => block.leaves_function(),
            MirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                condition.leaves_function()
                    || then_branch.leaves_function()
                    || else_branch.as_deref().is_some_and(Self::leaves_function)
            }
            _ => {
                let mut leaves = false;
                crate::ffi_safety::visit_children(self, &mut |child| {
                    leaves |= child.leaves_function();
                });
                leaves
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum MirStmt {
    Let {
        local_id: LocalId,
        value: MirExpr,
        span: ByteSpan,
    },
    Const(HirConst),
    Assign {
        target: MirExpr,
        op: AssignOp,
        value: MirExpr,
        span: ByteSpan,
    },
    Return {
        value: Option<MirExpr>,
        span: ByteSpan,
    },
    Assert {
        condition: MirExpr,
        message: Option<MirExpr>,
        span: ByteSpan,
    },
    While {
        condition: MirExpr,
        body: MirBlock,
        span: ByteSpan,
    },
    For {
        pattern: HirPattern,
        plan: MirIterationPlan,
        body: MirBlock,
        span: ByteSpan,
    },
    Defer {
        body: MirExpr,
        span: ByteSpan,
    },
    Expr(MirExpr),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirRange {
    pub start: MirExpr,
    pub end: MirExpr,
    pub step: Option<MirExpr>,
    pub ty: Ty,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirIterationPlan {
    pub source: MirIterationSource,
    pub item_type: Ty,
    pub order: IterationOrder,
    pub access: IterationAccess,
    pub effects: IterationEffectSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapters: Option<IterationAdapterGraph>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum MirIterationSource {
    Expression(MirExpr),
    Range(MirRange),
}

impl MirIterationPlan {
    /// The plan of `for item in list`.
    pub(crate) fn over_list(list: MirExpr, item_type: Ty) -> Self {
        Self {
            source: MirIterationSource::Expression(list),
            item_type,
            order: IterationOrder::SourceDefined,
            access: IterationAccess::ReadOnlyBorrow,
            effects: IterationEffectSummary::for_expression_source(),
            adapters: None,
        }
    }

    /// The plan of `for i in range`.
    pub(crate) fn over_range(range: MirRange) -> Self {
        Self {
            item_type: range.ty.clone(),
            source: MirIterationSource::Range(range),
            order: IterationOrder::SourceDefined,
            access: IterationAccess::ReadOnlyBorrow,
            effects: IterationEffectSummary::for_range_source(),
            adapters: None,
        }
    }

    /// Applies conservative adapter rewrites before CFG ownership analysis consumes the plan.
    pub fn apply_adapter_optimizations(&mut self) {
        let MirIterationSource::Expression(expr) = &mut self.source else {
            return;
        };
        if let Some(graph) = &mut self.adapters {
            elide_identity_map(expr, graph);
        }
    }

    /// Returns the normalized source consumed by CFG lowering after the MIR adapter pass.
    pub fn optimized_source(&self) -> MirIterationSource {
        self.source.clone()
    }

    pub fn visit_exprs(&self, mut visit: impl FnMut(&MirExpr)) {
        match &self.source {
            MirIterationSource::Expression(expr) => visit(expr),
            MirIterationSource::Range(range) => range.expressions().for_each(visit),
        }
    }

    pub fn visit_exprs_mut(&mut self, mut visit: impl FnMut(&mut MirExpr)) {
        match &mut self.source {
            MirIterationSource::Expression(expr) => visit(expr),
            MirIterationSource::Range(range) => range.expressions_mut().for_each(visit),
        }
    }
}

/// The loop that the adapter `expr` was expanded to, by its position in the block.
fn adapter_loop(expr: &mut MirExpr) -> Option<(&mut MirBlock, usize)> {
    let MirExprKind::Block(block) = &mut expr.kind else {
        return None;
    };
    let at = block
        .stmts
        .iter()
        .position(|stmt| matches!(stmt, MirStmt::For { .. }))?;
    Some((block, at))
}

/// Replaces `expr`, the source of a loop with the adapters `graph`, by the list it copies if it
/// is an identity `map`. The loop retains that list as it would have retained the copy.
///
/// `expr` was lowered before, so the maps further inside are gone already.
fn elide_identity_map(expr: &mut MirExpr, graph: &mut IterationAdapterGraph) {
    let span = expr.span;
    let may_elide = graph.permits_pure_fusion();
    let Some(node) = graph.nodes.iter().position(|node| node.span == span) else {
        return;
    };
    let Some((block, at)) = adapter_loop(expr) else {
        return;
    };
    let MirStmt::For { plan, .. } = &block.stmts[at] else {
        return;
    };
    let inner = plan.adapters.iter().flat_map(|graph| &graph.nodes);
    for (node, inner) in graph.nodes.iter_mut().zip(inner) {
        node.elided = inner.elided;
    }
    if may_elide
        && graph.nodes[node].is_identity_map()
        && matches!(plan.source, MirIterationSource::Expression(_))
        && let MirStmt::For { plan, .. } = block.stmts.swap_remove(at)
        && let MirIterationSource::Expression(source) = plan.source
    {
        graph.nodes[node].elided = true;
        *expr = source;
    }
}

impl MirRange {
    /// Range expressions in source evaluation order: start, end, then the optional step.
    pub fn expressions(&self) -> impl Iterator<Item = &MirExpr> {
        std::iter::once(&self.start)
            .chain(std::iter::once(&self.end))
            .chain(self.step.iter())
    }

    pub fn expressions_mut(&mut self) -> impl Iterator<Item = &mut MirExpr> {
        std::iter::once(&mut self.start)
            .chain(std::iter::once(&mut self.end))
            .chain(self.step.iter_mut())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirCallArg {
    pub expr: MirExpr,
    pub pass_by_mut: bool,
    pub span: ByteSpan,
}

/// Built-in methods that change their `List`, `Map` or `Pool` receiver, by the names MIR uses. A
/// List method carries no `mut self` mark, so these names are how a pass recognizes it.
pub const MUTATING_METHODS: [&str; 7] = [
    "push", "insert", "__pop", "__remove", "remove", "clear", "set",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirCallee {
    Function(FnId),
    ImportedFunction {
        module: String,
        name: String,
    },
    Method {
        receiver: Box<MirExpr>,
        method: String,
        is_mut_self: bool,
    },
    BuiltinCast(Ty),
    BuiltinFloatUnary(FloatUnaryOp, Box<MirExpr>),
    BuiltinFloatMinMax {
        receiver: Box<MirExpr>,
        is_max: bool,
    },
    BuiltinPrint {
        newline: bool,
    },
    BuiltinOk,
    BuiltinErr,
    BuiltinSome,
    Dynamic(Box<MirExpr>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirExpr {
    pub kind: MirExprKind,
    pub ty: Ty,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirStringPart {
    Literal(String),
    Expr {
        expr: Box<MirExpr>,
        format_spec: Option<String>,
        span: ByteSpan,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirStructLitField {
    pub name: String,
    pub value: MirExpr,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirMapEntry {
    pub key: MirExpr,
    pub value: MirExpr,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirMatchArm {
    pub pattern: HirPattern,
    pub guard: Option<MirExpr>,
    pub body: MirExpr,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MirExprKind {
    IntLit(String),
    FloatLit(String),
    StringLit(String),
    StringInterp(Vec<MirStringPart>),
    BoolLit(bool),
    NoneLit,
    Local(LocalId),
    ConstRef {
        name: String,
        decl_span: ByteSpan,
    },
    FnRef(FnId),
    ResultRef,
    ListLit(Vec<MirExpr>),
    MapLit(Vec<MirMapEntry>),
    TupleLit(Vec<MirExpr>),
    StructLit {
        struct_id: Option<StructId>,
        enum_variant: Option<(EnumId, String)>,
        fields: Vec<MirStructLitField>,
    },
    EnumVariant {
        enum_id: EnumId,
        variant: String,
    },
    Lambda {
        params: Vec<HirLambdaParam>,
        body: Box<MirExpr>,
    },
    Match {
        scrutinee: Box<MirExpr>,
        arms: Vec<MirMatchArm>,
    },
    Unary {
        op: UnaryOp,
        operand: Box<MirExpr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<MirExpr>,
        right: Box<MirExpr>,
        /// Concrete equality plan retained from HIR for `==` and `!=`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value_eq_plan: Option<avocet_hir::ValueEqPlan>,
        /// Typed equality request retained for generic monomorphization.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value_eq_requirement: Option<avocet_hir::ValueEqRequirement>,
    },
    Call {
        callee: MirCallee,
        args: Vec<MirCallArg>,
    },
    Field {
        base: Box<MirExpr>,
        field: String,
    },
    Index {
        base: Box<MirExpr>,
        index: Box<MirExpr>,
    },
    Try(Box<MirExpr>),
    Old {
        inner: Box<MirExpr>,
        raw_text: String,
    },
    If {
        condition: Box<MirExpr>,
        then_branch: MirBlock,
        else_branch: Option<Box<MirExpr>>,
    },
    Block(MirBlock),
    AsyncBlock(MirBlock),
    Error,
}

/// Root storage place of an lvalue expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RootPlace {
    Local(LocalId),
    Const { name: String, decl_span: ByteSpan },
    NonPlace,
}

impl MirExpr {
    /// Extracts the root storage binding for an expression (`x`, `x.f`, `x[i]`).
    pub fn root_place(&self) -> RootPlace {
        match &self.kind {
            MirExprKind::Local(id) => RootPlace::Local(*id),
            MirExprKind::ConstRef { name, decl_span } => RootPlace::Const {
                name: name.clone(),
                decl_span: *decl_span,
            },
            MirExprKind::Field { base, .. } | MirExprKind::Index { base, .. } => base.root_place(),
            _ => RootPlace::NonPlace,
        }
    }
}
