//! Concrete storage and ownership information for native Map values.
//!
//! Nodes refer to each other by index, so recursive record and enum definitions do not
//! recursively embed their own release plan. Layouts come exclusively from `ValueLayouts`.

use std::collections::HashMap;

use avocet_hir::{
    HirEnum, HirEnumVariantKind, MemoryLayout, Ty, ValueLayouts, ValueRepresentation,
};

/// A reference to one concrete type in a [`MapValuePlan`].
pub type ReleaseId = usize;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeRelease {
    String,
    Map,
    Closure,
    Pool,
    PythonObject,
    PythonError,
    Tensor,
    Database,
    Network,
}

/// Ownership of a stored value. Product and variant children describe the contents of a box,
/// which are visited only when its last reference is released.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseClass {
    Trivial,
    Runtime(RuntimeRelease),
    List(ReleaseId),
    Product { fields: Vec<(usize, ReleaseId)> },
    Variant { variants: Vec<Vec<ReleaseId>> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseNode {
    pub ty: Ty,
    pub layout: MemoryLayout,
    pub repr: ValueRepresentation,
    pub release: ReleaseClass,
}

/// The root layout and a finite graph of the concrete types needed to release it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MapValuePlan {
    pub root: ReleaseId,
    pub nodes: Vec<ReleaseNode>,
}

impl MapValuePlan {
    pub fn root(&self) -> &ReleaseNode {
        &self.nodes[self.root]
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedMapValue {
    pub ty: Ty,
    pub reason: String,
}

impl std::fmt::Display for UnsupportedMapValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.ty, self.reason)
    }
}

/// Builds a plan from the definitions visible to the current compilation unit.
pub struct MapValuePlanner<'a> {
    layouts: &'a ValueLayouts<'a>,
    enums: HashMap<&'a str, &'a HirEnum>,
}

impl<'a> MapValuePlanner<'a> {
    pub fn new(
        layouts: &'a ValueLayouts<'a>,
        enums: impl IntoIterator<Item = &'a HirEnum>,
    ) -> Self {
        Self {
            layouts,
            enums: enums.into_iter().map(|e| (e.name.as_str(), e)).collect(),
        }
    }

    pub fn plan(&self, ty: &Ty) -> Result<MapValuePlan, UnsupportedMapValue> {
        let mut builder = Builder {
            planner: self,
            ids: HashMap::new(),
            nodes: Vec::new(),
            depth: 0,
        };
        let root = builder.visit(ty)?;
        let plan = MapValuePlan {
            root,
            nodes: builder.nodes.into_iter().map(Option::unwrap).collect(),
        };
        plan.validate_native_release()?;
        Ok(plan)
    }
}

impl MapValuePlan {
    /// Reject list element ownership for which neither native backend has a release adapter.
    fn validate_native_release(&self) -> Result<(), UnsupportedMapValue> {
        for node in &self.nodes {
            let ReleaseClass::List(child) = node.release else {
                continue;
            };
            let supported = match self.nodes[child].release {
                ReleaseClass::Trivial
                | ReleaseClass::Runtime(RuntimeRelease::String | RuntimeRelease::Closure)
                | ReleaseClass::Product { .. }
                | ReleaseClass::Variant { .. } => true,
                ReleaseClass::List(inner) => matches!(
                    self.nodes[inner].release,
                    ReleaseClass::Trivial | ReleaseClass::Runtime(RuntimeRelease::String)
                ),
                _ => false,
            };
            if !supported {
                return Err(UnsupportedMapValue {
                    ty: node.ty.clone(),
                    reason: format!(
                        "native release of list elements of type '{}' is unsupported",
                        self.nodes[child].ty
                    ),
                });
            }
        }
        Ok(())
    }
}

struct Builder<'a, 'b> {
    planner: &'a MapValuePlanner<'b>,
    ids: HashMap<Ty, ReleaseId>,
    nodes: Vec<Option<ReleaseNode>>,
    depth: usize,
}

impl Builder<'_, '_> {
    fn reject(ty: &Ty, reason: impl Into<String>) -> UnsupportedMapValue {
        UnsupportedMapValue {
            ty: ty.clone(),
            reason: reason.into(),
        }
    }

    fn visit(&mut self, ty: &Ty) -> Result<ReleaseId, UnsupportedMapValue> {
        if let Some(id) = self.ids.get(ty) {
            return Ok(*id);
        }
        // Reject polymorphic recursion that continually creates new concrete types.
        if self.depth >= 128 || self.nodes.len() >= 4096 {
            return Err(Self::reject(
                ty,
                "type expansion exceeds the storage planning limit",
            ));
        }
        let layout = self
            .planner
            .layouts
            .memory_layout(ty)
            .map_err(|e| Self::reject(ty, e))?;
        let repr = self.planner.layouts.value_representation(ty);
        let id = self.nodes.len();
        self.ids.insert(ty.clone(), id);
        self.nodes.push(None);
        self.depth += 1;
        let release = self.classify(ty)?;
        self.depth -= 1;
        self.nodes[id] = Some(ReleaseNode {
            ty: ty.clone(),
            layout,
            repr,
            release,
        });
        Ok(id)
    }

    fn tagged_payload(
        &mut self,
        ty: &Ty,
        max_size: usize,
    ) -> Result<ReleaseId, UnsupportedMapValue> {
        let layout = self
            .planner
            .layouts
            .memory_layout(ty)
            .map_err(|e| Self::reject(ty, e))?;
        if layout.size > max_size || layout.align > 8 {
            let limit = if max_size <= 8 {
                "one-word"
            } else {
                "two-word"
            };
            return Err(Self::reject(
                ty,
                format!("tagged payload exceeds the current {limit} storage"),
            ));
        }
        self.visit(ty)
    }

    fn payload(&mut self, ty: &Ty) -> Result<ReleaseId, UnsupportedMapValue> {
        self.tagged_payload(ty, 8)
    }

    fn classify(&mut self, ty: &Ty) -> Result<ReleaseClass, UnsupportedMapValue> {
        use ReleaseClass::{List, Product, Runtime, Trivial, Variant};
        let layouts = self.planner.layouts;
        Ok(match ty {
            Ty::Error => return Err(Self::reject(ty, "type is unresolved")),
            Ty::Str => Runtime(RuntimeRelease::String),
            Ty::Fn { params, ret } => {
                if !params.iter().all(native_callable_value) || !native_callable_value(ret) {
                    return Err(Self::reject(
                        ty,
                        "function signature is not supported by the native callable ABI",
                    ));
                }
                Runtime(RuntimeRelease::Closure)
            }
            Ty::List(elem) => List(self.visit(elem)?),
            Ty::Map { key, value } => {
                if !matches!(key.as_ref(), Ty::I64 | Ty::Bool | Ty::Str) {
                    return Err(Self::reject(key, "unsupported Map key type"));
                }
                self.visit(value)?;
                Runtime(RuntimeRelease::Map)
            }
            Ty::Optional(_) if avocet_hir::is_niche_optional(ty) => Trivial,
            Ty::Optional(inner) => Variant {
                variants: vec![vec![], vec![self.tagged_payload(inner, 16)?]],
            },
            Ty::Result { ok, err } => Variant {
                variants: vec![
                    vec![self.tagged_payload(ok, 16)?],
                    vec![self.tagged_payload(err, 16)?],
                ],
            },
            Ty::Tuple(_) => {
                let fields = layouts
                    .record_field_types(ty)
                    .map_err(|e| Self::reject(ty, e))?;
                let layout = layouts.record_layout(ty).map_err(|e| Self::reject(ty, e))?;
                Product {
                    fields: fields
                        .iter()
                        .zip(layout.field_offsets)
                        .map(|(field, offset)| Ok((offset, self.visit(field)?)))
                        .collect::<Result<_, UnsupportedMapValue>>()?,
                }
            }
            Ty::Named { name, args } => {
                if let Some(def) = layouts.struct_def(name) {
                    if def.generic_params.len() != args.len() {
                        return Err(Self::reject(ty, "record type arguments are not concrete"));
                    }
                    let fields = layouts
                        .record_field_types(ty)
                        .map_err(|e| Self::reject(ty, e))?;
                    let layout = layouts.record_layout(ty).map_err(|e| Self::reject(ty, e))?;
                    Product {
                        fields: fields
                            .iter()
                            .zip(layout.field_offsets)
                            .map(|(field, offset)| Ok((offset, self.visit(field)?)))
                            .collect::<Result<_, UnsupportedMapValue>>()?,
                    }
                } else if let Some(def) = self.planner.enums.get(name.as_str()) {
                    if def.generic_params.len() != args.len() {
                        return Err(Self::reject(ty, "enum type arguments are not concrete"));
                    }
                    let subst: HashMap<_, _> = def
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(args.iter().cloned())
                        .collect();
                    let variants = def
                        .variants
                        .iter()
                        .map(|variant| {
                            let fields = match &variant.kind {
                                HirEnumVariantKind::Unit => vec![],
                                HirEnumVariantKind::Tuple(fields) => fields
                                    .iter()
                                    .map(|field| field.substitute(&subst))
                                    .collect(),
                                HirEnumVariantKind::Struct(fields) => fields
                                    .iter()
                                    .map(|field| field.ty.substitute(&subst))
                                    .collect(),
                            };
                            fields.iter().map(|field| self.payload(field)).collect()
                        })
                        .collect::<Result<_, UnsupportedMapValue>>()?;
                    Variant { variants }
                } else if !avocet_hir::needs_rc(ty) {
                    Trivial
                } else if name == "std.arena.Pool" {
                    if args.len() != 1 {
                        return Err(Self::reject(ty, "Pool element type is not concrete"));
                    }
                    self.visit(&args[0])?;
                    Runtime(RuntimeRelease::Pool)
                } else if name == avocet_ffi::PY_OBJECT {
                    Runtime(RuntimeRelease::PythonObject)
                } else if name == avocet_ffi::PY_ERROR {
                    Runtime(RuntimeRelease::PythonError)
                } else if name == avocet_hir::ty::TENSOR {
                    Runtime(RuntimeRelease::Tensor)
                } else if avocet_hir::ty::is_db_handle(name) {
                    Runtime(RuntimeRelease::Database)
                } else if avocet_hir::ty::is_network_handle(name) {
                    Runtime(RuntimeRelease::Network)
                } else {
                    return Err(Self::reject(
                        ty,
                        "missing concrete record or enum definition",
                    ));
                }
            }
            _ => Trivial,
        })
    }
}

/// Whether a type can occur in the native function-value calling convention.
pub fn native_callable_value(ty: &Ty) -> bool {
    match ty {
        Ty::Fn { params, ret } => {
            params.iter().all(native_callable_value) && native_callable_value(ret)
        }
        Ty::List(inner) | Ty::Optional(inner) => native_callable_value(inner),
        Ty::Map { key, value } => native_callable_value(key) && native_callable_value(value),
        Ty::Tuple(fields) => fields.iter().all(native_callable_value),
        Ty::Result { ok, err } => native_callable_value(ok) && native_callable_value(err),
        Ty::Named { args, .. } => args.iter().all(native_callable_value),
        Ty::I8
        | Ty::I16
        | Ty::I32
        | Ty::I64
        | Ty::U8
        | Ty::U16
        | Ty::U32
        | Ty::F32
        | Ty::F64
        | Ty::Bool
        | Ty::Unit
        | Ty::Str => true,
        Ty::U64 | Ty::Error => false,
    }
}
