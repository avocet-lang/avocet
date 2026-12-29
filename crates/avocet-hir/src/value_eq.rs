//! Concrete structural equality plans shared by HIR, MIR and code-generation backends.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use avocet_diag::ByteSpan;
use avocet_parser::BinaryOp;

use crate::{HirEnum, HirEnumVariantKind, HirStruct, Ty};

/// A typed `==` or `!=` site preserved until its operands are concrete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueEqRequirement {
    pub op: BinaryOp,
    pub operand_ty: Ty,
    pub span: ByteSpan,
    pub deferred: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ValueEqPlanId(pub u32);

/// State of a proof about an equality or ordering property.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProofState {
    Proven,
    Disproven,
    Conditional(String),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EqualityProperties {
    pub reflexive: ProofState,
    pub symmetric: ProofState,
    pub transitive: ProofState,
    pub hash_consistent: ProofState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderingProperties {
    pub supported: bool,
    pub reflexive: ProofState,
    pub antisymmetric: ProofState,
    pub transitive: ProofState,
    pub total: ProofState,
    /// `None` means the plan has no ordering operation.
    pub domain: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueEqProperties {
    pub equality: EqualityProperties,
    pub ordering: OrderingProperties,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ValueEqKind {
    ScalarEq,
    SequenceEq {
        element: ValueEqPlanId,
    },
    RecordEq {
        fields: Vec<(String, ValueEqPlanId)>,
    },
    TupleEq {
        elements: Vec<ValueEqPlanId>,
    },
    VariantEq {
        variants: Vec<(String, Vec<ValueEqPlanId>)>,
    },
    MapEq {
        key: ValueEqPlanId,
        value: ValueEqPlanId,
    },
    IdentityEq,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueEqPlanNode {
    pub ty: Ty,
    pub kind: ValueEqKind,
    pub properties: ValueEqProperties,
}

/// A typed, concrete equality plan. Child IDs form a graph so recursive record types do not
/// require infinitely nested plan values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueEqPlan {
    pub root: ValueEqPlanId,
    pub nodes: Vec<ValueEqPlanNode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueEqPlanError {
    pub ty: Ty,
    pub path: Vec<String>,
}

/// A generic equality requirement rejected after its type arguments become concrete.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueEqInstantiationError {
    pub op: BinaryOp,
    pub span: ByteSpan,
    pub operand_ty: Ty,
    pub error: ValueEqPlanError,
}

impl std::fmt::Display for ValueEqPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "type '{}' does not support value equality", self.ty)?;
        if !self.path.is_empty() {
            write!(f, " through {}", self.path.join(" -> "))?;
        }
        Ok(())
    }
}

impl std::error::Error for ValueEqPlanError {}

/// Whether values of `ty` compare with a primitive comparison that every backend implements:
/// a scalar (`ScalarEq`), an `Id<T>` identity (`IdentityEq`), or the niche optional `Id<T>?`
/// or `ffi.Ptr?`, whose `none` is the zero word, so word equality is its variant and payload
/// equality. Every other comparable type compares structurally, through its generated
/// equality function (DESIGN-FE-003).
pub fn has_primitive_equality(ty: &Ty) -> bool {
    matches!(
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
            | Ty::Bool
            | Ty::Str
            | Ty::Unit
    ) || matches!(
        ty,
        Ty::Named { name, .. } if matches!(
            name.as_str(),
            "std.arena.Id" | "std.time.Duration" | "std.time.Instant" | "ffi.Ptr"
        )
    ) || matches!(
        ty,
        Ty::Optional(inner) if matches!(
            inner.as_ref(),
            Ty::Named { name, .. } if matches!(name.as_str(), "std.arena.Id" | "ffi.Ptr")
        )
    )
}

impl ValueEqPlan {
    pub fn build(
        ty: &Ty,
        structs: &[HirStruct],
        enums: &[HirEnum],
    ) -> Result<Self, ValueEqPlanError> {
        let mut builder = PlanBuilder {
            structs,
            enums,
            nodes: Vec::new(),
            in_progress: HashMap::new(),
            path: Vec::new(),
        };
        let root = builder.plan(ty)?;
        Ok(Self {
            root,
            nodes: builder.nodes,
        })
    }

    pub fn node(&self, id: ValueEqPlanId) -> &ValueEqPlanNode {
        &self.nodes[id.0 as usize]
    }

    /// The fields of the Record node `record` that recurse directly into it: fields of type
    /// `T?` for the Record type `T` whose payload node is `record` itself, by field index.
    pub fn self_recursive_fields(&self, record: ValueEqPlanId) -> Vec<usize> {
        let ValueEqKind::RecordEq { fields } = &self.node(record).kind else {
            return Vec::new();
        };
        fields
            .iter()
            .enumerate()
            .filter(|(_, (_, child))| self.is_self_edge(record, *child))
            .map(|(index, _)| index)
            .collect()
    }

    /// Whether `optional` is the `T?` node of a field of the Record node `record` of type `T`
    /// whose payload is `record` itself.
    fn is_self_edge(&self, record: ValueEqPlanId, optional: ValueEqPlanId) -> bool {
        let node = self.node(optional);
        matches!(self.node(record).kind, ValueEqKind::RecordEq { .. })
            && matches!(&node.ty, Ty::Optional(inner) if **inner == self.node(record).ty)
            && matches!(&node.kind, ValueEqKind::VariantEq { variants }
                if variants.iter().all(|(_, payload)| payload.iter().all(|id| *id == record)))
    }

    /// Checks that code generation can compare values of this plan. Every finite plan is
    /// compared by the generated equality functions (DESIGN-FE-003), whatever its nesting.
    /// The only recursion is a Record's direct `T?` field of its own type, which the Record's
    /// function follows with an explicit work stack, so the native stack does not grow with
    /// the value depth (RFC-0019). Any other cycle is rejected.
    pub fn validate_current_lowering(&self) -> Result<(), ValueEqPlanError> {
        fn visit(
            plan: &ValueEqPlan,
            id: ValueEqPlanId,
            path: &mut Vec<String>,
            active: &mut Vec<ValueEqPlanId>,
            done: &mut std::collections::HashSet<ValueEqPlanId>,
        ) -> Result<(), ValueEqPlanError> {
            if done.contains(&id) {
                return Ok(());
            }
            if active.contains(&id) {
                // `record -> T? -> record` (entered at either node): a direct self-recursive
                // Record field.
                let start = active.iter().position(|active| *active == id).unwrap_or(0);
                if let [first, second] = active[start..]
                    && (plan.is_self_edge(first, second) || plan.is_self_edge(second, first))
                {
                    return Ok(());
                }
                return Err(ValueEqPlanError {
                    ty: plan.node(id).ty.clone(),
                    path: path.clone(),
                });
            }
            active.push(id);
            let node = plan.node(id);
            let children: Vec<(String, ValueEqPlanId)> = match &node.kind {
                ValueEqKind::ScalarEq | ValueEqKind::IdentityEq => Vec::new(),
                ValueEqKind::SequenceEq { element } => vec![("list element".into(), *element)],
                ValueEqKind::RecordEq { fields } => fields
                    .iter()
                    .map(|(name, child)| (format!("field `{name}`"), *child))
                    .collect(),
                ValueEqKind::TupleEq { elements } => elements
                    .iter()
                    .enumerate()
                    .map(|(index, child)| (format!("tuple element {index}"), *child))
                    .collect(),
                ValueEqKind::VariantEq { variants } => variants
                    .iter()
                    .flat_map(|(variant, fields)| {
                        fields
                            .iter()
                            .enumerate()
                            .map(move |(index, child)| (format!("{variant}[{index}]"), *child))
                    })
                    .collect(),
                ValueEqKind::MapEq { key, value } => {
                    vec![("Map key".into(), *key), ("Map value".into(), *value)]
                }
            };
            for (step, child) in children {
                path.push(step);
                visit(plan, child, path, active, done)?;
                path.pop();
            }
            active.pop();
            done.insert(id);
            Ok(())
        }
        visit(
            self,
            self.root,
            &mut Vec::new(),
            &mut Vec::new(),
            &mut std::collections::HashSet::new(),
        )
    }
}

struct PlanBuilder<'a> {
    structs: &'a [HirStruct],
    enums: &'a [HirEnum],
    nodes: Vec<ValueEqPlanNode>,
    in_progress: HashMap<Ty, ValueEqPlanId>,
    path: Vec<String>,
}

impl PlanBuilder<'_> {
    fn plan(&mut self, ty: &Ty) -> Result<ValueEqPlanId, ValueEqPlanError> {
        if let Some(id) = self.in_progress.get(ty) {
            return Ok(*id);
        }

        let id = ValueEqPlanId(self.nodes.len() as u32);
        self.in_progress.insert(ty.clone(), id);
        // A temporary scalar node reserves the stable ID before descending through recursive
        // record/enum fields. It is replaced before a successful plan is returned.
        self.nodes.push(ValueEqPlanNode {
            ty: ty.clone(),
            kind: ValueEqKind::ScalarEq,
            properties: unknown_properties(),
        });

        let kind = match ty {
            Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::Bool
            | Ty::Str
            | Ty::Unit => ValueEqKind::ScalarEq,
            Ty::F32 | Ty::F64 => ValueEqKind::ScalarEq,
            Ty::List(element) => {
                self.path.push("list element".into());
                let element = self.plan(element)?;
                self.path.pop();
                ValueEqKind::SequenceEq { element }
            }
            Ty::Tuple(elements) => {
                let mut plans = Vec::with_capacity(elements.len());
                for (index, element) in elements.iter().enumerate() {
                    self.path.push(format!("tuple element {index}"));
                    plans.push(self.plan(element)?);
                    self.path.pop();
                }
                ValueEqKind::TupleEq { elements: plans }
            }
            Ty::Optional(inner) => {
                self.path.push("Optional payload".into());
                let payload = self.plan(inner)?;
                self.path.pop();
                ValueEqKind::VariantEq {
                    variants: vec![("none".into(), Vec::new()), ("some".into(), vec![payload])],
                }
            }
            Ty::Result { ok, err } => {
                self.path.push("Result.Ok payload".into());
                let ok = self.plan(ok)?;
                self.path.pop();
                self.path.push("Result.Err payload".into());
                let err = self.plan(err)?;
                self.path.pop();
                ValueEqKind::VariantEq {
                    variants: vec![("Ok".into(), vec![ok]), ("Err".into(), vec![err])],
                }
            }
            Ty::Map { key, value } => {
                if !matches!(key.as_ref(), Ty::I64 | Ty::Bool | Ty::Str) {
                    self.path.push("Map key".into());
                    let error = self.error(key);
                    self.path.pop();
                    return Err(error);
                }
                let key = self.plan(key)?;
                self.path.push("Map value".into());
                let value = self.plan(value)?;
                self.path.pop();
                ValueEqKind::MapEq { key, value }
            }
            Ty::Named { name, args } if name == "std.arena.Id" => ValueEqKind::IdentityEq,
            Ty::Named { name, .. }
                if matches!(name.as_str(), "std.time.Duration" | "std.time.Instant")
                    || name == "ffi.Ptr" =>
            {
                ValueEqKind::ScalarEq
            }
            Ty::Named { name, args } => {
                if let Some(def) = self.structs.iter().find(|def| def.name == *name) {
                    let subst: HashMap<_, _> = def
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    let mut fields = Vec::with_capacity(def.fields.len());
                    for field in &def.fields {
                        self.path.push(format!("{}.{}", def.name, field.name));
                        fields.push((field.name.clone(), self.plan(&field.ty.substitute(&subst))?));
                        self.path.pop();
                    }
                    ValueEqKind::RecordEq { fields }
                } else if let Some(def) = self.enums.iter().find(|def| def.name == *name) {
                    let subst: HashMap<_, _> = def
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    let mut variants = Vec::with_capacity(def.variants.len());
                    for variant in &def.variants {
                        let mut fields = Vec::new();
                        match &variant.kind {
                            HirEnumVariantKind::Unit => {}
                            HirEnumVariantKind::Tuple(types) => {
                                for (index, field) in types.iter().enumerate() {
                                    self.path
                                        .push(format!("{}.{}[{index}]", def.name, variant.name));
                                    fields.push(self.plan(&field.substitute(&subst))?);
                                    self.path.pop();
                                }
                            }
                            HirEnumVariantKind::Struct(decls) => {
                                for field in decls {
                                    self.path.push(format!(
                                        "{}.{}.{}",
                                        def.name, variant.name, field.name
                                    ));
                                    fields.push(self.plan(&field.ty.substitute(&subst))?);
                                    self.path.pop();
                                }
                            }
                        }
                        variants.push((variant.name.clone(), fields));
                    }
                    ValueEqKind::VariantEq { variants }
                } else {
                    return Err(self.error(ty));
                }
            }
            Ty::Fn { .. } | Ty::Mut(_) | Ty::Error => return Err(self.error(ty)),
        };
        let properties = properties_for(ty, &kind, &self.nodes);
        self.nodes[id.0 as usize] = ValueEqPlanNode {
            ty: ty.clone(),
            kind,
            properties,
        };
        Ok(id)
    }

    fn error(&self, ty: &Ty) -> ValueEqPlanError {
        ValueEqPlanError {
            ty: ty.clone(),
            path: self.path.clone(),
        }
    }
}

fn scalar_properties(ty: &Ty) -> ValueEqProperties {
    let float = matches!(ty, Ty::F32 | Ty::F64);
    let total = matches!(
        ty,
        Ty::I8 | Ty::I16 | Ty::I32 | Ty::I64 | Ty::U8 | Ty::U16 | Ty::U32 | Ty::U64 | Ty::Str
    );
    ValueEqProperties {
        equality: EqualityProperties {
            reflexive: if float {
                ProofState::Conditional("operand is not NaN".into())
            } else {
                ProofState::Proven
            },
            symmetric: ProofState::Proven,
            transitive: if float {
                ProofState::Conditional("all operands are not NaN".into())
            } else {
                ProofState::Proven
            },
            hash_consistent: if float {
                ProofState::Unknown
            } else {
                ProofState::Proven
            },
        },
        ordering: OrderingProperties {
            supported: total || float,
            reflexive: if total {
                ProofState::Proven
            } else if float {
                ProofState::Conditional("operand is not NaN".into())
            } else {
                ProofState::Unknown
            },
            antisymmetric: if total || float {
                ProofState::Proven
            } else {
                ProofState::Unknown
            },
            transitive: if total || float {
                ProofState::Proven
            } else {
                ProofState::Unknown
            },
            total: if total {
                ProofState::Proven
            } else if float {
                ProofState::Conditional("operands are not NaN".into())
            } else {
                ProofState::Unknown
            },
            domain: (total || float).then(|| {
                if float {
                    "non-NaN values".into()
                } else {
                    "all values".into()
                }
            }),
        },
    }
}

fn unknown_properties() -> ValueEqProperties {
    let unknown = || ProofState::Unknown;
    ValueEqProperties {
        equality: EqualityProperties {
            reflexive: unknown(),
            symmetric: unknown(),
            transitive: unknown(),
            hash_consistent: unknown(),
        },
        ordering: OrderingProperties {
            supported: false,
            reflexive: unknown(),
            antisymmetric: unknown(),
            transitive: unknown(),
            total: unknown(),
            domain: None,
        },
    }
}

fn properties_for(ty: &Ty, kind: &ValueEqKind, nodes: &[ValueEqPlanNode]) -> ValueEqProperties {
    match kind {
        ValueEqKind::ScalarEq => scalar_properties(ty),
        ValueEqKind::IdentityEq => scalar_properties(&Ty::Unit),
        ValueEqKind::SequenceEq { element } => composite_properties(&[*element], nodes),
        ValueEqKind::TupleEq { elements } => composite_properties(elements, nodes),
        ValueEqKind::RecordEq { fields } => {
            let ids: Vec<_> = fields.iter().map(|(_, id)| *id).collect();
            composite_properties(&ids, nodes)
        }
        ValueEqKind::VariantEq { variants } => {
            let ids: Vec<_> = variants
                .iter()
                .flat_map(|(_, payloads)| payloads.iter().copied())
                .collect();
            composite_properties(&ids, nodes)
        }
        ValueEqKind::MapEq { key, value } => composite_properties(&[*key, *value], nodes),
    }
}

fn composite_properties(ids: &[ValueEqPlanId], nodes: &[ValueEqPlanNode]) -> ValueEqProperties {
    let properties: Vec<_> = ids
        .iter()
        .map(|id| &nodes[id.0 as usize].properties.equality)
        .collect();
    let merge = |pick: fn(&EqualityProperties) -> &ProofState| {
        let states: Vec<_> = properties.iter().map(|p| pick(p)).collect();
        if states.iter().all(|s| matches!(s, ProofState::Proven)) {
            ProofState::Proven
        } else if states.iter().any(|s| matches!(s, ProofState::Disproven)) {
            ProofState::Disproven
        } else if let Some(ProofState::Conditional(condition)) = states
            .iter()
            .find(|s| matches!(s, ProofState::Conditional(_)))
        {
            ProofState::Conditional(condition.clone())
        } else {
            ProofState::Unknown
        }
    };
    ValueEqProperties {
        equality: EqualityProperties {
            reflexive: merge(|p| &p.reflexive),
            symmetric: merge(|p| &p.symmetric),
            transitive: merge(|p| &p.transitive),
            hash_consistent: merge(|p| &p.hash_consistent),
        },
        ordering: OrderingProperties {
            supported: false,
            reflexive: ProofState::Unknown,
            antisymmetric: ProofState::Unknown,
            transitive: ProofState::Unknown,
            total: ProofState::Unknown,
            domain: None,
        },
    }
}
