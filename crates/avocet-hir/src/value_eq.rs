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

    /// Encodes a flat or nested List plan for the runtime equality helper. The low byte selects
    /// scalar, Optional-scalar, Result-scalar, or Id equality; each higher byte counts one nested
    /// List.
    pub fn sequence_eq_kind(&self, id: ValueEqPlanId) -> Option<i64> {
        let ValueEqKind::SequenceEq { element } = &self.node(id).kind else {
            return None;
        };
        let mut element = *element;
        let mut depth = 0i64;
        while let ValueEqKind::SequenceEq { element: child } = &self.node(element).kind {
            depth += 1;
            element = *child;
        }
        let element_node = self.node(element);
        let scalar_kind = |ty: &Ty| match ty {
            Ty::Str => Some(1),
            Ty::F64 => Some(2),
            Ty::F32 => Some(3),
            Ty::Error
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::Bool
            | Ty::Unit => Some(0),
            Ty::Named { name, .. }
                if matches!(
                    name.as_str(),
                    "std.time.Duration" | "std.time.Instant" | "ffi.Ptr"
                ) =>
            {
                Some(0)
            }
            _ => None,
        };
        let leaf = match (&element_node.kind, &element_node.ty) {
            (ValueEqKind::IdentityEq, Ty::Named { name, .. }) if name == "std.arena.Id" => Some(4),
            (ValueEqKind::TupleEq { elements }, Ty::Tuple(_)) if elements.is_empty() => Some(5),
            (ValueEqKind::VariantEq { .. }, Ty::Optional(inner)) => match inner.as_ref() {
                Ty::Named { name, .. } if name == "std.arena.Id" || name == "ffi.Ptr" => Some(0),
                _ => scalar_kind(inner).map(|kind| 16 + kind),
            },
            (ValueEqKind::VariantEq { .. }, Ty::Result { ok, err }) => {
                Some(32 + scalar_kind(ok)? + (scalar_kind(err)? << 4))
            }
            (ValueEqKind::ScalarEq, ty) => scalar_kind(ty),
            _ => None,
        };
        leaf.map(|leaf| (depth << 8) | leaf)
    }

    /// Checks whether the legacy backend path can lower every node in this plan today.
    /// Structural plan forms remain representable before all backends implement them.
    pub fn validate_current_lowering(&self) -> Result<(), ValueEqPlanError> {
        fn scalar_supported(ty: &Ty) -> bool {
            matches!(
                ty,
                Ty::Error
                    | Ty::I8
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
                Ty::Named { name, .. }
                    if matches!(name.as_str(), "std.time.Duration" | "std.time.Instant" | "ffi.Ptr")
            )
        }

        fn map_key_supported(ty: &Ty) -> bool {
            matches!(ty, Ty::I64 | Ty::Bool | Ty::Str)
        }

        fn map_value_supported(ty: &Ty) -> bool {
            matches!(
                ty,
                Ty::I64 | Ty::Bool | Ty::F32 | Ty::F64 | Ty::Str | Ty::Unit
            ) || matches!(ty, Ty::Optional(inner) if **inner == Ty::Str)
                || matches!(ty, Ty::Optional(_) | Ty::Result { .. })
                || matches!(ty, Ty::List(_))
                || matches!(ty, Ty::Tuple(_) | Ty::Named { .. } | Ty::Map { .. })
        }

        fn flat_element_supported(node: &ValueEqPlanNode) -> bool {
            scalar_supported(&node.ty)
                || matches!(
                    (&node.ty, &node.kind),
                    (Ty::Named { name, .. }, ValueEqKind::IdentityEq) if name == "std.arena.Id"
                )
                || matches!(
                    (&node.ty, &node.kind),
                    (Ty::Tuple(elements), ValueEqKind::TupleEq { elements: plans })
                        if elements.is_empty() && plans.is_empty()
                )
                || matches!(
                    (&node.ty, &node.kind),
                    (
                        Ty::Optional(inner),
                        ValueEqKind::VariantEq { .. }
                    ) if matches!(inner.as_ref(), Ty::Named { name, .. } if name == "std.arena.Id")
                        || matches!(inner.as_ref(), Ty::Named { name, .. } if name == "ffi.Ptr")
                        || scalar_supported(inner)
                )
                || matches!(
                    (&node.ty, &node.kind),
                    (Ty::Result { ok, err }, ValueEqKind::VariantEq { .. })
                        if scalar_supported(ok) && scalar_supported(err)
                )
        }

        fn check_aggregate(
            plan: &ValueEqPlan,
            id: ValueEqPlanId,
            path: &mut Vec<String>,
            active: &mut std::collections::HashSet<ValueEqPlanId>,
        ) -> Result<(), ValueEqPlanError> {
            let node = plan.node(id);
            let unsupported = || ValueEqPlanError {
                ty: node.ty.clone(),
                path: path.clone(),
            };
            if !active.insert(id) {
                return Err(unsupported());
            }
            let result = match &node.kind {
                ValueEqKind::ScalarEq if scalar_supported(&node.ty) => Ok(()),
                ValueEqKind::RecordEq { fields } => {
                    for (name, child) in fields {
                        path.push(format!("field `{name}`"));
                        check_aggregate(plan, *child, path, active)?;
                        path.pop();
                    }
                    Ok(())
                }
                ValueEqKind::TupleEq { elements } => {
                    for (index, child) in elements.iter().enumerate() {
                        path.push(format!("tuple element {index}"));
                        check_aggregate(plan, *child, path, active)?;
                        path.pop();
                    }
                    Ok(())
                }
                _ => Err(unsupported()),
            };
            active.remove(&id);
            result
        }

        fn check(
            plan: &ValueEqPlan,
            id: ValueEqPlanId,
            path: &mut Vec<String>,
            visited: &mut std::collections::HashSet<ValueEqPlanId>,
            allow_aggregate_root: bool,
        ) -> Result<(), ValueEqPlanError> {
            if !visited.insert(id) {
                return Ok(());
            }
            let node = plan.node(id);
            let unsupported = || ValueEqPlanError {
                ty: node.ty.clone(),
                path: path.clone(),
            };
            match &node.kind {
                ValueEqKind::ScalarEq if scalar_supported(&node.ty) => Ok(()),
                ValueEqKind::IdentityEq if matches!(&node.ty, Ty::Named { name, .. } if name == "std.arena.Id") => {
                    Ok(())
                }
                ValueEqKind::SequenceEq { element }
                    if flat_element_supported(plan.node(*element)) =>
                {
                    Ok(())
                }
                ValueEqKind::SequenceEq { element }
                    if matches!(plan.node(*element).kind, ValueEqKind::SequenceEq { .. }) =>
                {
                    path.push("nested list element".into());
                    let result = check(plan, *element, path, visited, false);
                    path.pop();
                    result
                }
                ValueEqKind::SequenceEq { element }
                    if matches!(
                        plan.node(*element).kind,
                        ValueEqKind::RecordEq { .. } | ValueEqKind::TupleEq { .. }
                    ) =>
                {
                    path.push("list aggregate element".into());
                    let result = check_aggregate(
                        plan,
                        *element,
                        path,
                        &mut std::collections::HashSet::new(),
                    );
                    path.pop();
                    result
                }
                ValueEqKind::SequenceEq { element }
                    if matches!(
                        (&plan.node(*element).ty, &plan.node(*element).kind),
                        (Ty::Named { .. }, ValueEqKind::VariantEq { .. })
                    ) =>
                {
                    path.push("list enum element".into());
                    let result = check(plan, *element, path, visited, false);
                    path.pop();
                    result
                }
                ValueEqKind::VariantEq { variants }
                    if matches!(
                        node.ty,
                        Ty::Optional(_) | Ty::Result { .. } | Ty::Named { .. }
                    ) =>
                {
                    for (variant, fields) in variants {
                        for (index, child) in fields.iter().enumerate() {
                            path.push(format!("{variant}[{index}]"));
                            match &plan.node(*child).kind {
                                ValueEqKind::RecordEq { .. } | ValueEqKind::TupleEq { .. } => {
                                    check_aggregate(
                                        plan,
                                        *child,
                                        path,
                                        &mut std::collections::HashSet::new(),
                                    )?;
                                }
                                _ => check(plan, *child, path, visited, false)?,
                            }
                            path.pop();
                        }
                    }
                    Ok(())
                }
                ValueEqKind::TupleEq { elements } if elements.is_empty() => Ok(()),
                ValueEqKind::MapEq { key, value } => {
                    let value_node = plan.node(*value);
                    let variant_scalar = matches!(
                        (&value_node.ty, &value_node.kind),
                        (
                            Ty::Optional(_) | Ty::Result { .. },
                            ValueEqKind::VariantEq { variants },
                        ) if variants.iter().all(|(_, fields)| fields.iter().all(|field| {
                            matches!(plan.node(*field).kind, ValueEqKind::ScalarEq)
                                && scalar_supported(&plan.node(*field).ty)
                        }))
                    );
                    let variant_aggregate = matches!(
                        (&value_node.ty, &value_node.kind),
                        (
                            Ty::Optional(_) | Ty::Result { .. },
                            ValueEqKind::VariantEq { variants },
                        ) if variants.iter().all(|(_, fields)| fields.iter().all(|field| {
                            matches!(
                                plan.node(*field).kind,
                                ValueEqKind::ScalarEq
                                    | ValueEqKind::RecordEq { .. }
                                    | ValueEqKind::TupleEq { .. }
                                    | ValueEqKind::VariantEq { .. }
                            )
                        }))
                    );
                    let list_value = matches!(value_node.kind, ValueEqKind::SequenceEq { .. })
                        && plan.sequence_eq_kind(*value).is_some();
                    let composite_list_value = match &value_node.kind {
                        ValueEqKind::SequenceEq { element } => matches!(
                            (&plan.node(*element).ty, &plan.node(*element).kind),
                            (
                                _,
                                ValueEqKind::RecordEq { .. } | ValueEqKind::TupleEq { .. }
                            ) | (Ty::Named { .. }, ValueEqKind::VariantEq { .. })
                        ),
                        _ => false,
                    };
                    let aggregate_value = matches!(
                        value_node.kind,
                        ValueEqKind::RecordEq { .. } | ValueEqKind::TupleEq { .. }
                    );
                    let enum_value = matches!(
                        (&value_node.ty, &value_node.kind),
                        (Ty::Named { .. }, ValueEqKind::VariantEq { .. })
                    );
                    let identity_value = matches!(
                        (&value_node.ty, &value_node.kind),
                        (Ty::Named { name, .. }, ValueEqKind::IdentityEq)
                            if name == "std.arena.Id"
                    );
                    let nested_map_value = matches!(value_node.kind, ValueEqKind::MapEq { .. });
                    let value_kind_supported = matches!(value_node.kind, ValueEqKind::ScalarEq)
                        || variant_scalar
                        || variant_aggregate
                        || list_value
                        || composite_list_value
                        || aggregate_value
                        || enum_value
                        || identity_value;
                    let value_kind_supported = value_kind_supported || nested_map_value;
                    if !matches!(plan.node(*key).kind, ValueEqKind::ScalarEq)
                        || !value_kind_supported
                        || !map_key_supported(&plan.node(*key).ty)
                        || !map_value_supported(&plan.node(*value).ty)
                    {
                        let is_key = !map_key_supported(&plan.node(*key).ty);
                        path.push(if is_key { "Map key" } else { "Map value" }.into());
                        let value_node = if is_key {
                            plan.node(*key)
                        } else {
                            plan.node(*value)
                        };
                        let error = ValueEqPlanError {
                            ty: value_node.ty.clone(),
                            path: path.clone(),
                        };
                        path.pop();
                        return Err(error);
                    }
                    path.push("Map key".into());
                    check(plan, *key, path, visited, false)?;
                    path.pop();
                    path.push("Map value".into());
                    let result = if aggregate_value {
                        check_aggregate(plan, *value, path, &mut std::collections::HashSet::new())
                    } else {
                        check(plan, *value, path, visited, false)
                    };
                    path.pop();
                    result
                }
                ValueEqKind::TupleEq { .. } | ValueEqKind::RecordEq { .. }
                    if allow_aggregate_root =>
                {
                    check_aggregate(plan, id, path, &mut std::collections::HashSet::new())
                }
                _ => Err(unsupported()),
            }
        }

        check(
            self,
            self.root,
            &mut Vec::new(),
            &mut std::collections::HashSet::new(),
            true,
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
            Ty::Fn { .. } | Ty::Error => return Err(self.error(ty)),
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
