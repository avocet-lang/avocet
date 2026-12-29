//! Position-independent concrete storage and ownership plans for native values (RFC-0025,
//! DESIGN-MEM-011).
//!
//! Nodes refer to each other by [`ReleaseId`], so recursive record and enum definitions form a
//! finite graph without unbounded embedding. All byte layouts and representations come exclusively
//! from [`ValueLayouts`] (`DESIGN-MEM-006`).

use std::cell::RefCell;
use std::collections::HashMap;

use avocet_diag::ScopedValueKind;
use avocet_hir::{
    BOX_PAYLOAD_OFFSET, HirEnum, HirStruct, MemoryLayout, Ty, ValueLayouts, ValueRepresentation,
};

/// A reference to one concrete type node in a [`ReleasePlan`].
pub type ReleaseId = usize;

/// Runtime-owned handle kinds whose release is delegated to a fixed `avocet-rt` destructor.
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

impl RuntimeRelease {
    pub fn available_on_wasm(&self) -> bool {
        matches!(self, Self::String | Self::Map | Self::Closure | Self::Pool)
    }

    /// Returns the `avocet-rt` drop symbol responsible for releasing this handle kind.
    pub const fn drop_symbol(self) -> &'static str {
        match self {
            Self::String => "avocet_str_drop",
            Self::Map => "avocet_map_drop_v1",
            Self::Closure => "avocet_closure_drop",
            Self::Pool => "avocet_arena_drop",
            Self::PythonObject => "avocet_py_object_drop",
            Self::PythonError => "avocet_py_error_drop",
            Self::Tensor => "avocet_tensor_drop",
            Self::Database => "avocet_db_drop",
            Self::Network => "avocet_net_drop",
        }
    }
}

/// Ownership classification of a stored concrete value. Product and variant children describe the
/// contents of a heap box, which are visited only when its last reference is released.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReleaseClass {
    Trivial,
    Runtime(RuntimeRelease),
    List(ReleaseId),
    Product { fields: Vec<(usize, ReleaseId)> },
    Variant { variants: Vec<VariantBox> },
}

/// The heap box one variant allocates: its byte size with the 8-byte tag, and the byte offset
/// and node of each payload. The variants of an `Optional` or a `Result` share one size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantBox {
    pub size: usize,
    pub fields: Vec<(usize, ReleaseId)>,
}

/// One concrete type node in a [`ReleasePlan`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseNode {
    pub ty: Ty,
    pub layout: MemoryLayout,
    pub repr: ValueRepresentation,
    pub release: ReleaseClass,
}

/// The root layout and a finite graph of all concrete types needed to release it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleasePlan {
    pub root: ReleaseId,
    pub nodes: Vec<ReleaseNode>,
}

impl ReleasePlan {
    pub fn root(&self) -> &ReleaseNode {
        &self.nodes[self.root]
    }

    pub fn is_trivial(&self) -> bool {
        matches!(self.root().release, ReleaseClass::Trivial)
    }

    /// Byte offset of payload `index` of variant `variant` in the box of the root type.
    pub fn payload_offset(&self, variant: usize, index: usize) -> Option<usize> {
        let ReleaseClass::Variant { variants } = &self.root().release else {
            return None;
        };
        Some(variants.get(variant)?.fields.get(index)?.0)
    }

    /// The one box size of `variants`, or `None` when it depends on the tag.
    pub fn uniform_box_size(variants: &[VariantBox]) -> Option<usize> {
        let size = variants.first()?.size;
        variants.iter().all(|v| v.size == size).then_some(size)
    }

    /// Whether the root value is a string, or a list of scalars or strings: a buffer foreign
    /// code may hold, which a synchronous C callback keeps pinned while it runs (RFC-0004 rule 1).
    pub fn is_foreign_buffer(&self) -> bool {
        match self.root().release {
            ReleaseClass::Runtime(RuntimeRelease::String) => true,
            ReleaseClass::List(elem) => matches!(
                self.nodes[elem].release,
                ReleaseClass::Trivial | ReleaseClass::Runtime(RuntimeRelease::String)
            ),
            _ => false,
        }
    }
}

/// Structured rejection returned when a concrete type has no valid native release plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedRelease {
    pub ty: Ty,
    pub reason: String,
    within_map: bool,
}

impl std::fmt::Display for UnsupportedRelease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.ty, self.reason)
    }
}

/// The kind of scope-bound capability `ty` is, if any: `ffi.View<T>`, `ffi.PinGuard<T>`,
/// `TaskHandle<T>`, or `TaskScope` (RFC-0025 §4, ADR-0025 Q2). This is the single
/// classification that the front-end storage rule (`E6010`/`E2044`), [`ReleasePlanner`], and
/// the backends use. `ffi.Ptr<T>` is not scope-bound.
pub fn scoped_capability_kind(ty: &Ty) -> Option<ScopedValueKind> {
    match ty.named_type_name()? {
        avocet_ffi::FFI_VIEW => Some(ScopedValueKind::FfiView),
        avocet_ffi::FFI_PIN_GUARD => Some(ScopedValueKind::FfiPinGuard),
        "TaskHandle" | "TaskScope" => Some(ScopedValueKind::Task),
        _ => None,
    }
}

/// Whether `ty` is a scope-bound capability that must not be stored in a heap box or container
/// (RFC-0025 §4, ADR-0025 Q2). `ffi.Ptr<T>` is explicitly allowed and is not scoped.
pub fn is_scoped_capability(ty: &Ty) -> bool {
    scoped_capability_kind(ty).is_some()
}

/// A scope-bound capability stored inside another value: what it is and where it sits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredScopedValue<'t> {
    pub capability: &'t Ty,
    pub kind: ScopedValueKind,
    /// Steps from the outer type to the capability, such as `["list element", "optional payload"]`.
    pub path: Vec<String>,
}

impl StoredScopedValue<'_> {
    /// The nesting path joined from the outside in: `list element → optional payload`.
    pub fn path_text(&self) -> String {
        self.path.join(" → ")
    }
}

/// The first scope-bound capability that `ty` stores inside an optional, `Result`, tuple,
/// collection, or generic type argument (RFC-0025 §4). A capability that is `ty` itself is not
/// stored, and a capability's own type arguments are not storage (`TaskHandle<i64?>` is a task
/// whose result is optional), so neither is searched. A function type takes and returns values:
/// `fn(TaskScope)` stores nothing, and `fn() -> [TaskHandle<i64>]` returns a list that does. Record and enum definitions are checked at their declarations, so a named type is
/// searched only through its type arguments and the search always ends. The front end reports
/// this as `E6010` or `E2044`; [`ReleasePlanner`] rejects the same types again.
pub fn find_stored_scoped(ty: &Ty) -> Option<StoredScopedValue<'_>> {
    fn step<'t>(ty: &'t Ty, label: String) -> Option<StoredScopedValue<'t>> {
        let mut found = match scoped_capability_kind(ty) {
            Some(kind) => StoredScopedValue {
                capability: ty,
                kind,
                path: Vec::new(),
            },
            None => find_stored_scoped(ty)?,
        };
        found.path.insert(0, label);
        Some(found)
    }
    match ty {
        Ty::Optional(inner) => step(inner, "optional payload".into()),
        Ty::List(inner) => step(inner, "list element".into()),
        Ty::Result { ok, err } => {
            step(ok, "Result ok value".into()).or_else(|| step(err, "Result error value".into()))
        }
        Ty::Map { key, value } => {
            step(key, "map key".into()).or_else(|| step(value, "map value".into()))
        }
        Ty::Tuple(elems) => elems
            .iter()
            .enumerate()
            .find_map(|(i, e)| step(e, format!("tuple element {i}"))),
        Ty::Named { name, args } if !is_scoped_capability(ty) => args
            .iter()
            .enumerate()
            .find_map(|(i, a)| step(a, format!("type argument {i} of '{name}'"))),
        Ty::Fn { params, ret } => {
            let part = |ty, label: String| {
                let mut found = find_stored_scoped(ty)?;
                found.path.insert(0, label);
                Some(found)
            };
            params
                .iter()
                .enumerate()
                .find_map(|(i, p)| part(p, format!("function parameter {i}")))
                .or_else(|| part(ret, "function result".into()))
        }
        _ => None,
    }
}

/// [`find_stored_scoped`] without the path: the stored capability itself.
pub fn stored_scoped_capability(ty: &Ty) -> Option<&Ty> {
    find_stored_scoped(ty).map(|found| found.capability)
}

/// Builds and caches position-independent [`ReleasePlan`]s per concrete [`Ty`] for a compilation
/// unit.
pub struct ReleasePlanner<'a> {
    layouts: ValueLayouts<'a>,
    enums: HashMap<&'a str, &'a HirEnum>,
    cache: RefCell<HashMap<Ty, Result<ReleasePlan, UnsupportedRelease>>>,
}

impl<'a> ReleasePlanner<'a> {
    pub fn new(layouts: &ValueLayouts<'a>, enums: impl IntoIterator<Item = &'a HirEnum>) -> Self {
        Self {
            layouts: layouts.clone(),
            enums: enums.into_iter().map(|e| (e.name.as_str(), e)).collect(),
            cache: RefCell::new(HashMap::new()),
        }
    }

    pub fn from_defs(structs: &'a [HirStruct], enums: &'a [HirEnum]) -> Self {
        Self {
            layouts: ValueLayouts::new(structs),
            enums: enums.iter().map(|e| (e.name.as_str(), e)).collect(),
            cache: RefCell::new(HashMap::new()),
        }
    }

    pub fn layouts(&self) -> &ValueLayouts<'a> {
        &self.layouts
    }

    /// Returns the cached or newly derived [`ReleasePlan`] for `ty`.
    pub fn plan(&self, ty: &Ty) -> Result<ReleasePlan, UnsupportedRelease> {
        if let Some(cached) = self.cache.borrow().get(ty) {
            return cached.clone();
        }
        let result = self.build(ty);
        self.cache.borrow_mut().insert(ty.clone(), result.clone());
        result
    }

    /// The shared plan can fail inside a Map, or describe an external resource the
    /// WASM runtime cannot release. Check Map subgraphs so unrelated fields keep
    /// their own target diagnostics.
    pub(crate) fn wasm_map_storage_rejection(&self, ty: &Ty) -> Option<UnsupportedRelease> {
        let plan = match self.plan(ty) {
            Ok(plan) => plan,
            Err(error) => return error.within_map.then_some(error),
        };
        if !plan.nodes.iter().any(is_native_only_resource) {
            return None;
        }
        for map in &plan.nodes {
            let Ty::Map { value, .. } = &map.ty else {
                continue;
            };
            let Ok(value_plan) = self.plan(value) else {
                continue;
            };
            if let Some(resource) = value_plan
                .nodes
                .iter()
                .find(|node| is_native_only_resource(node))
            {
                return Some(Builder::reject(
                    &resource.ty,
                    "its runtime release is not available on wasm32-wasip2",
                ));
            }
        }
        None
    }

    /// Number of distinct concrete types cached in this planner.
    pub fn cache_len(&self) -> usize {
        self.cache.borrow().len()
    }

    fn build(&self, ty: &Ty) -> Result<ReleasePlan, UnsupportedRelease> {
        let mut builder = Builder {
            planner: self,
            ids: HashMap::new(),
            nodes: Vec::new(),
            depth: 0,
        };
        let root = builder.visit(ty)?;
        let plan = ReleasePlan {
            root,
            nodes: builder.nodes.into_iter().map(Option::unwrap).collect(),
        };
        plan.validate_native_release()?;
        Ok(plan)
    }
}

fn is_native_only_resource(node: &ReleaseNode) -> bool {
    matches!(&node.release, ReleaseClass::Runtime(kind) if !kind.available_on_wasm())
}

impl ReleasePlan {
    /// Verifies that every managed list element uses a pointer-sized slot compatible with
    /// `AvocetList` and `avocet_list_drop_with_drop_at` (ADR-0025 Q1).
    fn validate_native_release(&self) -> Result<(), UnsupportedRelease> {
        for node in &self.nodes {
            let ReleaseClass::List(child) = node.release else {
                continue;
            };
            let elem = &self.nodes[child];
            if !matches!(elem.release, ReleaseClass::Trivial)
                && (elem.layout.size != 8 || elem.layout.align != 8)
            {
                return Err(UnsupportedRelease {
                    ty: node.ty.clone(),
                    reason: format!(
                        "native release of list elements of type '{}' requires an 8-byte pointer layout",
                        elem.ty
                    ),
                    within_map: matches!(self.root().ty, Ty::Map { .. }),
                });
            }
        }
        Ok(())
    }
}

struct Builder<'a, 'b> {
    planner: &'a ReleasePlanner<'b>,
    ids: HashMap<Ty, ReleaseId>,
    nodes: Vec<Option<ReleaseNode>>,
    depth: usize,
}

impl Builder<'_, '_> {
    fn reject(ty: &Ty, reason: impl Into<String>) -> UnsupportedRelease {
        UnsupportedRelease {
            ty: ty.clone(),
            reason: reason.into(),
            within_map: false,
        }
    }

    fn visit(&mut self, ty: &Ty) -> Result<ReleaseId, UnsupportedRelease> {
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
        if is_scoped_capability(ty) {
            return Err(Self::reject(
                ty,
                "scoped handle cannot be stored in a box or container",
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
        let release = self.classify(ty).map_err(|mut error| {
            error.within_map |= matches!(ty, Ty::Map { .. });
            error
        })?;
        self.depth -= 1;
        self.nodes[id] = Some(ReleaseNode {
            ty: ty.clone(),
            layout,
            repr,
            release,
        });
        Ok(id)
    }

    fn tagged_payload(&mut self, ty: &Ty) -> Result<ReleaseId, UnsupportedRelease> {
        if is_scoped_capability(ty) {
            return Err(Self::reject(
                ty,
                "scoped handle cannot be stored in a box or container",
            ));
        }
        let layout = self
            .planner
            .layouts
            .memory_layout(ty)
            .map_err(|e| Self::reject(ty, e))?;
        if layout.size > 16 || layout.align > 8 {
            return Err(Self::reject(
                ty,
                "tagged payload exceeds the current two-word storage",
            ));
        }
        self.visit(ty)
    }

    fn classify(&mut self, ty: &Ty) -> Result<ReleaseClass, UnsupportedRelease> {
        use ReleaseClass::{List, Product, Runtime, Trivial, Variant};
        let layouts = &self.planner.layouts;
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
                // The pointer's destructor needs no signature data, but a callable
                // must pass values its ABI can actually represent and release.
                for ty in params.iter().chain([ret.as_ref()]) {
                    self.visit(ty)?;
                }
                Runtime(RuntimeRelease::Closure)
            }
            // An address: the caller keeps the value.
            Ty::Mut(inner) => {
                self.visit(inner)?;
                Trivial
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
            Ty::Optional(_) | Ty::Result { .. } => {
                let fields = match ty {
                    Ty::Optional(inner) => vec![
                        vec![],
                        vec![(BOX_PAYLOAD_OFFSET, self.tagged_payload(inner)?)],
                    ],
                    Ty::Result { ok, err } => vec![
                        vec![(BOX_PAYLOAD_OFFSET, self.tagged_payload(ok)?)],
                        vec![(BOX_PAYLOAD_OFFSET, self.tagged_payload(err)?)],
                    ],
                    _ => unreachable!(),
                };
                let size = layouts
                    .tagged_box_size(ty)
                    .map_err(|e| Self::reject(ty, e))?;
                Variant {
                    variants: fields
                        .into_iter()
                        .map(|fields| VariantBox { size, fields })
                        .collect(),
                }
            }
            // Empty tuple `()` is zero-sized and needs no RC (Invariant R1).
            Ty::Tuple(elems) if elems.is_empty() => Trivial,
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
                        .collect::<Result<_, UnsupportedRelease>>()?,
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
                            .collect::<Result<_, UnsupportedRelease>>()?,
                    }
                } else if let Some(def) = self.planner.enums.get(name.as_str()) {
                    if def.generic_params.len() != args.len() {
                        return Err(Self::reject(ty, "enum type arguments are not concrete"));
                    }
                    let variants = (0..def.variants.len())
                        .map(|tag| {
                            let payloads = def.variant_payloads(tag, args).unwrap_or_default();
                            let children = payloads
                                .iter()
                                .map(|payload| self.tagged_payload(payload))
                                .collect::<Result<Vec<_>, UnsupportedRelease>>()?;
                            let layout = layouts
                                .enum_box_layout(&payloads)
                                .map_err(|e| Self::reject(ty, e))?;
                            Ok(VariantBox {
                                size: layout.size,
                                fields: layout.field_offsets.into_iter().zip(children).collect(),
                            })
                        })
                        .collect::<Result<_, UnsupportedRelease>>()?;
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
        Ty::List(inner) | Ty::Optional(inner) | Ty::Mut(inner) => native_callable_value(inner),
        Ty::Map { key, value } => {
            crate::map_value::is_supported_map_key(key) && native_callable_value(value)
        }
        Ty::Tuple(fields) => fields.iter().all(native_callable_value),
        Ty::Result { ok, err } => native_callable_value(ok) && native_callable_value(err),
        Ty::Named { args, .. } => {
            !is_scoped_capability(ty) && args.iter().all(native_callable_value)
        }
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
        | Ty::Unit
        | Ty::Str => true,
        Ty::Error => false,
    }
}
