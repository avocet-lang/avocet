use avocet_diag::{ByteSpan, ContextSymbol, DiagnosticSpan};
use avocet_parser::{AssignOp, BinaryOp, ContractKind, UnaryOp};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

use crate::ty::Ty;

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FnId(pub usize);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StructId(pub usize);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EnumId(pub usize);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TraitId(pub usize);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LocalId(pub usize);

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BindingOrigin {
    /// Local `let` binding; stores exact byte offset where `"mut "` can be inserted.
    Let { insert_mut_at: usize },
    /// Function parameter; stores exact byte offset right before its type annotation.
    Param { insert_mut_at: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalInfo {
    pub id: LocalId,
    pub name: String,
    pub is_mut: bool,
    pub ty: Ty,
    pub decl_span: ByteSpan,
    pub origin: BindingOrigin,
    /// A read-only binding that borrows, like a default parameter, an element that another
    /// binding keeps alive and unchanged for this binding's whole scope: an immutable parameter
    /// of an inlined `sort_by` comparator. It owns no reference (RFC-0011).
    #[serde(default)]
    pub borrowed: bool,
    /// Argument binding created by the MIR inliner and eligible for Perceus borrow inference.
    #[serde(default)]
    pub inline_arg: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirParam {
    pub local_id: LocalId,
    pub name: String,
    pub is_mut: bool,
    pub is_self: bool,
    pub ty: Ty,
    pub has_default: bool,
    pub span: ByteSpan,
    pub insert_mut_at: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirContract {
    pub kind: ContractKind,
    pub condition: HirExpr,
    /// The clause as written; an inherited one names the parameters of the implementation.
    pub raw_text: String,
    pub span: ByteSpan,
    /// Set for a clause of the trait method that this method implements (ADR-0030).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inherited: Option<InheritedClause>,
}

/// Where a method's inherited clause is written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InheritedClause {
    /// The module of the trait; `None` for the module of the implementation.
    pub module: Option<String>,
    pub span: ByteSpan,
    /// Whether the text names nothing but parameters, so that it means the same in the
    /// implementation.
    pub names_parameters_only: bool,
}

/// The contracts of a trait method. The module of the trait generates a function for each
/// condition and each `old(...)` operand, and implementations call them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraitMethodContracts {
    pub clauses: Vec<TraitClause>,
    /// The declaration of the method, for diagnostics in other modules. Exports compared for
    /// early cutoff leave out the sites (see [`ContractBlocker::origin`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<DiagnosticSpan>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraitClause {
    pub kind: ContractKind,
    pub raw_text: String,
    pub span: ByteSpan,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site: Option<DiagnosticSpan>,
    /// After the parameters it takes the values of `olds` and, if `reads_result`, the result.
    pub check: TraitClauseFn,
    pub olds: Vec<TraitClauseFn>,
    pub reads_result: bool,
}

/// A function that the module of a trait generates for a part of a clause.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraitClauseFn {
    pub name: String,
    /// The parameters of the method that it takes, by position.
    pub params: Vec<usize>,
    pub ty: Ty,
    /// The text of an `old(...)`.
    pub raw_text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FnSig {
    pub id: FnId,
    pub is_pub: bool,
    pub is_async: bool,
    pub name: String,
    pub generic_params: Vec<String>,
    #[serde(default)]
    pub generic_bounds: Vec<(String, String)>,
    pub params: Vec<HirParam>,
    pub return_type: Ty,
    pub contract_texts: Vec<String>,
    /// A valid `@inline` hint (RFC-0020). The compiler may ignore it.
    #[serde(default)]
    pub inline_hint: bool,
    /// Why contract clauses cannot call this function (RFC-0030). Known once its module is
    /// lowered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_blocker: Option<ContractBlocker>,
    pub span: ByteSpan,
}

/// The first thing in a function that contract clauses may not do.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContractBlocker {
    pub label: String,
    /// Its location with line and column computed, so another module can report it. Exports
    /// compared for early cutoff leave it out: it moves with every edit above it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<DiagnosticSpan>,
}

impl FnSig {
    /// Whether the compiler synthesized this function: for a declared parameter or field
    /// default (`f$default$p`, `Type$m$default$p`, `Struct$field$f`), for a clause of a trait
    /// method (`Trait$contract$m$0`), for an `invariant` (`Struct$invariant$0`), or for a method
    /// ([`HirImpl::functions`]). Other modules call it although it is not `pub`.
    pub fn is_synthesized(&self) -> bool {
        [
            "$default$",
            "$field$",
            TRAIT_CLAUSE_FN,
            INVARIANT_FN,
            IMPL_FN,
        ]
        .iter()
        .any(|part| self.name.contains(part))
    }

    /// The type of this function as a value.
    pub fn value_ty(&self) -> Ty {
        Ty::Fn {
            params: self
                .params
                .iter()
                .map(|p| Ty::of_param(p.ty.clone(), p.is_mut))
                .collect(),
            ret: Box::new(self.return_type.clone()),
        }
    }

    pub fn format_signature(&self) -> String {
        let mut out = String::new();
        if self.is_pub {
            out.push_str("pub ");
        }
        if self.is_async {
            out.push_str("async ");
        }
        out.push_str("fn ");
        out.push_str(&self.name);
        if !self.generic_params.is_empty() {
            out.push('<');
            for (i, g) in self.generic_params.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                out.push_str(g);
                let traits: Vec<&str> = self
                    .generic_bounds
                    .iter()
                    .filter(|(p, _)| p == g)
                    .map(|(_, t)| t.as_str())
                    .collect();
                if !traits.is_empty() {
                    out.push_str(": ");
                    out.push_str(&traits.join(" + "));
                }
            }
            out.push('>');
        }
        out.push('(');
        for (i, p) in self.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            if p.is_self {
                if p.is_mut {
                    out.push_str("mut self");
                } else {
                    out.push_str("self");
                }
            } else {
                out.push_str(&p.name);
                out.push_str(": ");
                if p.is_mut {
                    out.push_str("mut ");
                }
                out.push_str(&p.ty.to_string());
            }
        }
        out.push(')');
        if self.return_type != Ty::Unit {
            out.push_str(" -> ");
            out.push_str(&self.return_type.to_string());
        }
        out
    }

    pub fn to_context_symbol(&self) -> ContextSymbol {
        ContextSymbol {
            name: self.name.clone(),
            signature: self.format_signature(),
            contracts: self.contract_texts.clone(),
        }
    }

    pub fn min_arity(&self) -> usize {
        self.params.iter().filter(|p| !p.has_default).count()
    }

    pub fn max_arity(&self) -> usize {
        self.params.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirConst {
    pub is_pub: bool,
    pub name: String,
    pub ty: Ty,
    pub value: HirExpr,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirFn {
    pub sig: FnSig,
    pub locals: Vec<LocalInfo>,
    pub contracts: Vec<HirContract>,
    pub body: HirBlock,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirTest {
    pub name: String,
    pub locals: Vec<LocalInfo>,
    pub body: HirBlock,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirStructField {
    pub is_pub: bool,
    pub name: String,
    pub ty: Ty,
    pub default: Option<HirExpr>,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirInvariant {
    /// The positions of the fields that the condition reads. The function
    /// named by [`invariant_fn`] takes these fields.
    pub reads: Vec<usize>,
    pub raw_text: String,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirStruct {
    pub id: StructId,
    pub is_pub: bool,
    pub name: String,
    pub generic_params: Vec<String>,
    pub fields: Vec<HirStructField>,
    pub invariants: Vec<HirInvariant>,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HirEnumVariantKind {
    Unit,
    Tuple(Vec<Ty>),
    Struct(Vec<HirStructField>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirEnumVariant {
    pub name: String,
    pub kind: HirEnumVariantKind,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirEnum {
    pub id: EnumId,
    pub is_pub: bool,
    pub name: String,
    pub generic_params: Vec<String>,
    pub variants: Vec<HirEnumVariant>,
    pub span: ByteSpan,
}

impl HirEnum {
    /// The payload types of variant `tag`, in declaration order, with the enum's type parameters
    /// replaced by `args`.
    pub fn variant_payloads(&self, tag: usize, args: &[Ty]) -> Option<Vec<Ty>> {
        let subst: HashMap<String, Ty> = self
            .generic_params
            .iter()
            .cloned()
            .zip(args.iter().cloned())
            .collect();
        Some(match &self.variants.get(tag)?.kind {
            HirEnumVariantKind::Unit => Vec::new(),
            HirEnumVariantKind::Tuple(tys) => tys.iter().map(|ty| ty.substitute(&subst)).collect(),
            HirEnumVariantKind::Struct(fields) => fields
                .iter()
                .map(|field| field.ty.substitute(&subst))
                .collect(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirUse {
    pub path: Vec<String>,
    pub alias: String,
    pub span: ByteSpan,
    /// RFC-0004 foreign import metadata (`use c "sqlite3.h"` / `use py "numpy"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreign: Option<HirForeignImport>,
}

/// Resolved `use c "..."` / `use py "..."` import.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirForeignImport {
    pub lang: avocet_parser::ForeignLang,
    /// Header path or Python module name exactly as written in the source.
    pub source: String,
    /// Module path recorded on calls (`c:sqlite3.h`, `py:numpy`).
    pub module: String,
    /// Absolute header path when `use c` resolved a header on disk (Week 41 scanner).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    /// Number of C function prototypes projected from the resolved header.
    #[serde(default)]
    pub projected_fns: usize,
    /// Native library linked for this import (`sqlite3.h` → `sqlite3`); `None` for C runtime
    /// headers. Overridden by `avocet build --link` (Week 42).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// C prototypes this program actually calls, in name order: the code generators declare
    /// exactly these symbols with the C ABI (Week 42).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub functions: Vec<avocet_ffi::CFnSig>,
    /// `c_layout` structs these functions take or return by value, and the structs nested in
    /// them, by tag (FFI-6): the code generators convert their values and classify them for
    /// the platform C ABI.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub structs: Vec<avocet_ffi::CStruct>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirTrait {
    pub id: TraitId,
    pub is_pub: bool,
    pub name: String,
    pub generic_params: Vec<String>,
    pub methods: Vec<FnSig>,
    /// The contracts of each method.
    #[serde(default)]
    pub contracts: Vec<TraitMethodContracts>,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirImpl {
    pub generic_params: Vec<String>,
    pub trait_id: Option<TraitId>,
    pub trait_name: Option<String>,
    pub target_type: Ty,
    pub methods: Vec<HirFn>,
    /// The bounds on `generic_params`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generic_bounds: Vec<(String, String)>,
    /// The function that calls of each of `methods` use instead: for one without `self`, and for
    /// all when the name of the target type does not tell its implementations apart
    /// (`impl Tr for i64`, `[T]`, `Box<str>`) or belongs to another module. It takes a receiver
    /// as its first argument.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub functions: Vec<Option<FnId>>,
    pub span: ByteSpan,
}

/// The part before the target type in the name of a function in [`HirImpl::functions`].
pub const IMPL_FN: &str = "$impl$";

/// The part of the name of a function for a clause of a trait method.
pub(crate) const TRAIT_CLAUSE_FN: &str = "$contract$";

/// The part of the name of a function that evaluates an `invariant` of a struct.
pub const INVARIANT_FN: &str = "$invariant$";

/// The name of the function that evaluates invariant `index` of `struct_name`. For a struct of
/// another module, `module.Struct`, it is the name that calls use (`module.Struct$invariant$0`).
pub fn invariant_fn(struct_name: &str, index: usize) -> String {
    format!("{struct_name}{INVARIANT_FN}{index}")
}

/// The name in the source of a function or method that MIR calls `name`: `label` for
/// `lib--Named-label` and for `lib--Named-label$impl$i64`.
pub fn source_method_name(name: &str) -> &str {
    let name = name.split(IMPL_FN).next().unwrap_or(name);
    name.rsplit('-').next().unwrap_or(name)
}

/// A trait method that a function implements, for calls whose receiver has a type parameter's
/// type until monomorphization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImplFn {
    pub trait_name: String,
    pub method: String,
    pub generic_params: Vec<String>,
    pub target_type: Ty,
    /// The module that defines `function`; `None` for this one.
    pub module: Option<String>,
    pub function: String,
}

/// `T: Trait` on a type parameter of a struct or enum.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeBound {
    /// The position of the type parameter.
    pub index: usize,
    pub param: String,
    pub trait_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirProgram {
    pub imports: Vec<HirUse>,
    pub consts: Vec<HirConst>,
    pub structs: Vec<HirStruct>,
    pub enums: Vec<HirEnum>,
    pub traits: Vec<HirTrait>,
    pub impls: Vec<HirImpl>,
    pub functions: Vec<HirFn>,
    pub tests: Vec<HirTest>,
    /// The structs of the modules this program imports, named as it spells them
    /// (`module.Type`), with the types their fields mention qualified the same way.
    #[serde(default)]
    pub imported_structs: Vec<HirStruct>,
    /// The enums of the modules this program imports, named like `imported_structs`.
    #[serde(default)]
    pub imported_enums: Vec<HirEnum>,
    /// The public constants of the modules this program imports, named like `imported_structs`
    /// (`module.NAME`). Each value is the literal the constant evaluates to; a constant with no
    /// scalar or `str` value is left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_consts: Vec<HirConst>,
    /// The trait bounds on the type parameters of this module's structs and enums, by type name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub type_bounds: BTreeMap<String, Vec<TypeBound>>,
    /// The trait methods that functions of this module and of those it imports implement.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub impl_fns: Vec<ImplFn>,
    /// `@deprecated` / `@experimental` status of this module's declarations (RFC-0020).
    #[serde(default)]
    pub api_status: crate::attributes::ApiStatusTable,
    /// Concrete equality plans keyed by the source span of `==` / `!=` expressions.
    #[serde(default)]
    pub value_eq_plans: std::collections::HashMap<ByteSpan, crate::value_eq::ValueEqPlan>,
    /// Typed equality requests, including generic comparisons whose plans are deferred to
    /// monomorphization.
    #[serde(default)]
    pub value_eq_requirements:
        std::collections::HashMap<ByteSpan, crate::value_eq::ValueEqRequirement>,
}

impl HirImpl {
    /// The methods that belong to the type, without those that are functions.
    pub fn type_methods(&self) -> impl Iterator<Item = &HirFn> {
        let mut functions = self.functions.iter();
        self.methods
            .iter()
            .filter(move |_| functions.next().is_none_or(Option::is_none))
    }
}

impl HirProgram {
    pub fn fn_sig(&self, id: FnId) -> Option<&FnSig> {
        self.functions.get(id.0).map(|f| &f.sig)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirBlock {
    pub stmts: Vec<HirStmt>,
    pub tail_expr: Option<Box<HirExpr>>,
    pub ty: Ty,
    pub span: ByteSpan,
    /// The body of a closure expanded in place that contains a `return`: a `return` in it, but
    /// not one in a nested block of this kind, ends this block with the returned value.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ends_return: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum HirStmt {
    Let {
        local_id: LocalId,
        value: HirExpr,
        span: ByteSpan,
    },
    Const(HirConst),
    Return {
        value: Option<HirExpr>,
        span: ByteSpan,
    },
    Assert {
        condition: HirExpr,
        message: Option<HirExpr>,
        span: ByteSpan,
    },
    While {
        condition: HirExpr,
        body: HirBlock,
        span: ByteSpan,
    },
    For {
        pattern: HirPattern,
        plan: HirIterationPlan,
        body: HirBlock,
        span: ByteSpan,
    },
    Defer {
        body: HirExpr,
        span: ByteSpan,
    },
    Assign {
        target: HirExpr,
        op: AssignOp,
        value: HirExpr,
        span: ByteSpan,
    },
    Expr(HirExpr),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirRange {
    pub start: HirExpr,
    pub end: HirExpr,
    pub step: Option<HirExpr>,
    pub ty: Ty,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirIterationPlan {
    pub source: HirIterationSource,
    pub item_type: Ty,
    pub order: IterationOrder,
    pub access: IterationAccess,
    pub effects: IterationEffectSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapters: Option<IterationAdapterGraph>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum HirIterationSource {
    Expression(HirExpr),
    Range(HirRange),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IterationOrder {
    SourceDefined,
    Unspecified,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IterationAccess {
    ReadOnlyBorrow,
}

/// Source-to-result adapter chain, in evaluation order (innermost first).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IterationAdapterGraph {
    pub source_type: Ty,
    pub nodes: Vec<IterationAdapterNode>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IterationAdapterKind {
    Map,
    Filter,
    Enumerate,
    Any,
    All,
    Count,
    Find,
    Fold,
    Reversed,
    Sorted,
    SortBy,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IterationAdapterNode {
    pub kind: IterationAdapterKind,
    pub input_type: Ty,
    pub output_type: Ty,
    pub closure: Option<IterationClosureSummary>,
    pub span: ByteSpan,
    #[serde(default)]
    pub elided: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IterationClosureSummary {
    pub effects: IterationEffectSummary,
    /// The closure returns its sole parameter unchanged and captures no values.
    pub identity_parameter: Option<usize>,
}

impl IterationAdapterGraph {
    pub fn from_expression(expr: &HirExpr) -> Option<Self> {
        fn adapter_kind(method: &str) -> Option<IterationAdapterKind> {
            Some(match method {
                "map" => IterationAdapterKind::Map,
                "filter" => IterationAdapterKind::Filter,
                "enumerate" => IterationAdapterKind::Enumerate,
                "any" => IterationAdapterKind::Any,
                "all" => IterationAdapterKind::All,
                "count" => IterationAdapterKind::Count,
                "find" => IterationAdapterKind::Find,
                "fold" => IterationAdapterKind::Fold,
                "reversed" => IterationAdapterKind::Reversed,
                "sorted" => IterationAdapterKind::Sorted,
                "sort_by" => IterationAdapterKind::SortBy,
                _ => return None,
            })
        }

        fn closure_summary(args: &[HirExpr]) -> Option<IterationClosureSummary> {
            let HirExpr {
                kind: HirExprKind::Lambda { params, body },
                ..
            } = args.first()?
            else {
                return None;
            };
            let identity_parameter = match (&params[..], &body.kind) {
                ([param], HirExprKind::Local(local)) if *local == param.local_id => Some(0),
                _ => None,
            };
            let effects = if identity_parameter.is_some() {
                IterationEffectSummary::pure_item_callback()
            } else {
                IterationEffectSummary::unknown_callback()
            };
            Some(IterationClosureSummary {
                effects,
                identity_parameter,
            })
        }

        fn collect(expr: &HirExpr, nodes: &mut Vec<IterationAdapterNode>) -> Option<Ty> {
            if let HirExprKind::Block(block) = &expr.kind {
                fn nested_graph(block: &HirBlock) -> Option<IterationAdapterGraph> {
                    for stmt in block.stmts.iter().rev() {
                        match stmt {
                            HirStmt::For { plan, .. } => {
                                if let Some(graph) = &plan.adapters {
                                    return Some(graph.clone());
                                }
                            }
                            HirStmt::While { body, .. } => {
                                if let Some(graph) = nested_graph(body) {
                                    return Some(graph);
                                }
                            }
                            _ => {}
                        }
                    }
                    None
                }
                let graph = nested_graph(block)?;
                nodes.extend(graph.nodes);
                return Some(graph.source_type);
            }
            let HirExprKind::Call {
                callee:
                    HirCallee::Method {
                        receiver, method, ..
                    },
                args,
            } = &expr.kind
            else {
                return None;
            };
            let kind = adapter_kind(method)?;
            let source_type = collect(receiver, nodes).unwrap_or_else(|| receiver.ty.clone());
            nodes.push(IterationAdapterNode {
                kind,
                input_type: receiver.ty.clone(),
                output_type: expr.ty.clone(),
                closure: closure_summary(args),
                span: expr.span,
                elided: false,
            });
            Some(source_type)
        }

        let mut nodes = Vec::new();
        let source_type = collect(expr, &mut nodes)?;
        Some(Self { source_type, nodes })
    }

    pub fn empty(source_type: Ty) -> Self {
        Self {
            source_type,
            nodes: Vec::new(),
        }
    }

    pub fn append(
        &mut self,
        kind: IterationAdapterKind,
        input_type: Ty,
        output_type: Ty,
        closure: Option<IterationClosureSummary>,
        span: ByteSpan,
    ) {
        self.nodes.push(IterationAdapterNode {
            kind,
            input_type,
            output_type,
            closure,
            span,
            elided: false,
        });
    }

    /// Conservative gate used by MIR before it removes or combines adapter stages.
    pub fn permits_pure_fusion(&self) -> bool {
        let Some(first) = self.nodes.first().and_then(|node| node.closure.as_ref()) else {
            return false;
        };
        if !first.effects.permits_pure_fusion_with(&first.effects) {
            return false;
        }
        self.nodes.windows(2).all(|pair| {
            let (Some(left), Some(right)) = (pair[0].closure.as_ref(), pair[1].closure.as_ref())
            else {
                return false;
            };
            left.effects.permits_pure_fusion_with(&right.effects)
        })
    }
}

impl IterationClosureSummary {
    pub fn from_expression(expr: &HirExpr) -> Self {
        let HirExprKind::Lambda { params, body } = &expr.kind else {
            return Self {
                effects: IterationEffectSummary::unknown_callback(),
                identity_parameter: None,
            };
        };
        let identity_parameter = match (&params[..], &body.kind) {
            ([param], HirExprKind::Local(local)) if *local == param.local_id => Some(0),
            _ => None,
        };
        let effects = if identity_parameter.is_some() {
            IterationEffectSummary::pure_item_callback()
        } else {
            IterationEffectSummary::unknown_callback()
        };
        Self {
            effects,
            identity_parameter,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IterationEffectSummary {
    pub side_effects: IterationFact<IterationSideEffectSet>,
    pub traps: IterationFact<IterationTrapSet>,
    pub evaluation_order: IterationFact<IterationEvaluationOrder>,
    pub termination: IterationFact<IterationTermination>,
    pub ownership: IterationFact<IterationOwnership>,
    pub item_dependencies: IterationFact<IterationItemDependency>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IterationFact<T> {
    Known(T),
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IterationSideEffectSet {
    None,
    MayOccur,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IterationTrapSet {
    None,
    MayTrap,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IterationEvaluationOrder {
    SourceOnceBeforeIteration,
    RangeStartEndStep,
    AdapterInvocationInSourceOrder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IterationTermination {
    Finite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IterationOwnership {
    SourceRetainedItemBorrowed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum IterationItemDependency {
    Independent,
    DependsOnSourcePosition,
}

impl IterationEffectSummary {
    fn pure_item_callback() -> Self {
        Self {
            side_effects: IterationFact::Known(IterationSideEffectSet::None),
            traps: IterationFact::Known(IterationTrapSet::None),
            evaluation_order: IterationFact::Known(
                IterationEvaluationOrder::AdapterInvocationInSourceOrder,
            ),
            termination: IterationFact::Known(IterationTermination::Finite),
            ownership: IterationFact::Known(IterationOwnership::SourceRetainedItemBorrowed),
            item_dependencies: IterationFact::Known(IterationItemDependency::Independent),
        }
    }

    fn unknown_callback() -> Self {
        Self {
            side_effects: IterationFact::Unknown,
            traps: IterationFact::Unknown,
            evaluation_order: IterationFact::Known(
                IterationEvaluationOrder::AdapterInvocationInSourceOrder,
            ),
            termination: IterationFact::Unknown,
            ownership: IterationFact::Unknown,
            item_dependencies: IterationFact::Unknown,
        }
    }

    pub fn for_expression_source() -> Self {
        Self {
            side_effects: IterationFact::Unknown,
            traps: IterationFact::Unknown,
            evaluation_order: IterationFact::Known(
                IterationEvaluationOrder::SourceOnceBeforeIteration,
            ),
            termination: IterationFact::Known(IterationTermination::Finite),
            ownership: IterationFact::Unknown,
            item_dependencies: IterationFact::Unknown,
        }
    }

    pub fn for_range_source() -> Self {
        Self {
            side_effects: IterationFact::Unknown,
            traps: IterationFact::Unknown,
            evaluation_order: IterationFact::Known(IterationEvaluationOrder::RangeStartEndStep),
            termination: IterationFact::Known(IterationTermination::Finite),
            ownership: IterationFact::Unknown,
            item_dependencies: IterationFact::Known(
                IterationItemDependency::DependsOnSourcePosition,
            ),
        }
    }

    /// Conservatively permits fusion only when every fact needed by the current pure-loop
    /// transformation is known. This gate does not authorize fusion of effectful adapters.
    pub fn permits_pure_fusion_with(&self, next: &Self) -> bool {
        self.permits_pure_fusion() && next.permits_pure_fusion()
    }

    fn permits_pure_fusion(&self) -> bool {
        matches!(
            self.side_effects,
            IterationFact::Known(IterationSideEffectSet::None)
        ) && matches!(self.traps, IterationFact::Known(IterationTrapSet::None))
            && matches!(self.evaluation_order, IterationFact::Known(_))
            && matches!(
                self.termination,
                IterationFact::Known(IterationTermination::Finite)
            )
            && matches!(
                self.ownership,
                IterationFact::Known(IterationOwnership::SourceRetainedItemBorrowed)
            )
            && matches!(
                self.item_dependencies,
                IterationFact::Known(IterationItemDependency::Independent)
            )
    }
}

impl HirIterationPlan {
    pub fn expression(source: HirExpr, item_type: Ty) -> Self {
        let order = if matches!(source.ty, Ty::Map { .. }) {
            IterationOrder::Unspecified
        } else {
            IterationOrder::SourceDefined
        };
        let adapters = IterationAdapterGraph::from_expression(&source);
        Self {
            source: HirIterationSource::Expression(source),
            item_type,
            order,
            access: IterationAccess::ReadOnlyBorrow,
            effects: IterationEffectSummary::for_expression_source(),
            adapters,
        }
    }

    pub fn range(range: HirRange) -> Self {
        Self {
            item_type: range.ty.clone(),
            source: HirIterationSource::Range(range),
            order: IterationOrder::SourceDefined,
            access: IterationAccess::ReadOnlyBorrow,
            effects: IterationEffectSummary::for_range_source(),
            adapters: None,
        }
    }

    pub fn visit_exprs(&self, mut visit: impl FnMut(&HirExpr)) {
        match &self.source {
            HirIterationSource::Expression(source) => visit(source),
            HirIterationSource::Range(range) => {
                visit(&range.start);
                visit(&range.end);
                if let Some(step) = &range.step {
                    visit(step);
                }
            }
        }
    }

    pub fn any_expr(&self, mut predicate: impl FnMut(&HirExpr) -> bool) -> bool {
        match &self.source {
            HirIterationSource::Expression(source) => predicate(source),
            HirIterationSource::Range(range) => {
                predicate(&range.start)
                    || predicate(&range.end)
                    || range.step.as_ref().is_some_and(predicate)
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirExpr {
    pub kind: HirExprKind,
    pub ty: Ty,
    pub span: ByteSpan,
}

/// A float method that is one IEEE 754 operation on every target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FloatUnaryOp {
    Abs,
    Sqrt,
}

impl FloatUnaryOp {
    /// The name of the method, which the MIR and MLIR operations carry too.
    pub fn name(self) -> &'static str {
        match self {
            Self::Abs => "abs",
            Self::Sqrt => "sqrt",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HirCallee {
    Function(FnId),
    ImportedFunction {
        module: String,
        name: String,
        param_muts: Vec<bool>,
    },
    Method {
        receiver: Box<HirExpr>,
        method: String,
        /// The trait whose implementation is called, named as [`HirImpl::trait_name`].
        trait_name: Option<String>,
        is_mut_self: bool,
        param_muts: Vec<bool>,
    },
    BuiltinCast(Ty),
    BuiltinClamp(Box<HirExpr>),
    /// `abs` or `sqrt` of a float, kept as an operation for IEEE-aware backend lowering.
    BuiltinFloatUnary(FloatUnaryOp, Box<HirExpr>),
    /// Float min/max, kept as an operation so backends can preserve NaNs and signed zero.
    BuiltinFloatMinMax {
        receiver: Box<HirExpr>,
        is_max: bool,
    },
    BuiltinPrint {
        newline: bool,
    },
    BuiltinOk,
    BuiltinErr,
    BuiltinSome,
    Dynamic(Box<HirExpr>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HirStringPart {
    Literal(String),
    Expr {
        expr: Box<HirExpr>,
        format_spec: Option<String>,
        span: ByteSpan,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirStructLitField {
    pub name: String,
    pub value: HirExpr,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirMapEntry {
    pub key: HirExpr,
    pub value: HirExpr,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirLambdaParam {
    pub local_id: LocalId,
    pub name: String,
    /// The parameter is a variable of the caller. A closure called with a value can still change
    /// its own copy: `LocalInfo::is_mut` tells that.
    pub is_mut: bool,
    pub ty: Ty,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirMatchArm {
    pub pattern: HirPattern,
    pub guard: Option<HirExpr>,
    pub body: HirExpr,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HirPattern {
    pub kind: HirPatternKind,
    pub ty: Ty,
    pub span: ByteSpan,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HirPatternKind {
    Wildcard,
    IntLit(String),
    FloatLit(String),
    StringLit(String),
    BoolLit(bool),
    NoneLit,
    Binding(LocalId),
    Tuple(Vec<HirPattern>),
    Some(Box<HirPattern>),
    Ok(Box<HirPattern>),
    Err(Box<HirPattern>),
    EnumVariant {
        enum_id: Option<EnumId>,
        enum_name: String,
        variant: String,
        args: Vec<HirPattern>,
    },
    StructVariant {
        enum_id: Option<EnumId>,
        enum_name: String,
        variant: String,
        fields: Vec<(String, HirPattern)>,
    },
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HirExprKind {
    IntLit(String),
    FloatLit(String),
    StringLit(String),
    StringInterp(Vec<HirStringPart>),
    BoolLit(bool),
    NoneLit,
    Local(LocalId),
    ConstRef {
        name: String,
        decl_span: ByteSpan,
    },
    FnRef(FnId),
    ResultRef,
    ListLit(Vec<HirExpr>),
    MapLit(Vec<HirMapEntry>),
    TupleLit(Vec<HirExpr>),
    StructLit {
        struct_id: Option<StructId>,
        enum_variant: Option<(EnumId, String)>,
        fields: Vec<HirStructLitField>,
    },
    EnumVariant {
        enum_id: EnumId,
        variant: String,
    },
    Lambda {
        params: Vec<HirLambdaParam>,
        body: Box<HirExpr>,
    },
    Match {
        scrutinee: Box<HirExpr>,
        arms: Vec<HirMatchArm>,
    },
    Unary {
        op: UnaryOp,
        operand: Box<HirExpr>,
    },
    Binary {
        op: BinaryOp,
        left: Box<HirExpr>,
        right: Box<HirExpr>,
    },
    Call {
        callee: HirCallee,
        args: Vec<HirExpr>,
    },
    Field {
        base: Box<HirExpr>,
        field: String,
        field_span: ByteSpan,
    },
    Index {
        base: Box<HirExpr>,
        index: Box<HirExpr>,
    },
    Try(Box<HirExpr>),
    Old {
        inner: Box<HirExpr>,
        raw_text: String,
    },
    If {
        condition: Box<HirExpr>,
        then_branch: HirBlock,
        else_branch: Option<Box<HirExpr>>,
    },
    Block(HirBlock),
    AsyncBlock(HirBlock),
    Error,
}

#[cfg(test)]
mod iteration_plan_tests {
    use super::*;

    #[test]
    fn expression_plan_records_only_proven_source_facts() {
        let source = HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::Map {
                key: Box::new(Ty::Str),
                value: Box::new(Ty::I64),
            },
            span: ByteSpan::default(),
        };
        let plan = HirIterationPlan::expression(source, Ty::Tuple(vec![Ty::Str, Ty::I64]));

        assert_eq!(plan.order, IterationOrder::Unspecified);
        assert_eq!(
            plan.effects.evaluation_order,
            IterationFact::Known(IterationEvaluationOrder::SourceOnceBeforeIteration)
        );
        assert_eq!(
            plan.effects.termination,
            IterationFact::Known(IterationTermination::Finite)
        );
        assert_eq!(plan.effects.side_effects, IterationFact::Unknown);
        assert_eq!(plan.effects.traps, IterationFact::Unknown);
        assert_eq!(plan.effects.ownership, IterationFact::Unknown);
        assert_eq!(plan.effects.item_dependencies, IterationFact::Unknown);
    }

    #[test]
    fn range_plan_records_evaluation_and_cursor_dependencies() {
        let expr = || HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::I64,
            span: ByteSpan::default(),
        };
        let plan = HirIterationPlan::range(HirRange {
            start: expr(),
            end: expr(),
            step: Some(expr()),
            ty: Ty::I64,
            span: ByteSpan::default(),
        });

        assert_eq!(
            plan.effects.evaluation_order,
            IterationFact::Known(IterationEvaluationOrder::RangeStartEndStep)
        );
        assert_eq!(
            plan.effects.item_dependencies,
            IterationFact::Known(IterationItemDependency::DependsOnSourcePosition)
        );
        assert_eq!(
            plan.effects.termination,
            IterationFact::Known(IterationTermination::Finite)
        );
    }

    #[test]
    fn unknown_or_observable_effects_block_pure_fusion() {
        let pure = IterationEffectSummary {
            side_effects: IterationFact::Known(IterationSideEffectSet::None),
            traps: IterationFact::Known(IterationTrapSet::None),
            evaluation_order: IterationFact::Known(
                IterationEvaluationOrder::SourceOnceBeforeIteration,
            ),
            termination: IterationFact::Known(IterationTermination::Finite),
            ownership: IterationFact::Known(IterationOwnership::SourceRetainedItemBorrowed),
            item_dependencies: IterationFact::Known(IterationItemDependency::Independent),
        };
        assert!(pure.permits_pure_fusion_with(&pure));

        let mut unknown = pure.clone();
        unknown.side_effects = IterationFact::Unknown;
        assert!(!unknown.permits_pure_fusion_with(&pure));

        let mut observable = pure.clone();
        observable.traps = IterationFact::Known(IterationTrapSet::MayTrap);
        assert!(!observable.permits_pure_fusion_with(&pure));
    }
}
