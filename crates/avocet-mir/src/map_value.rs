//! Map-specific view over the position-independent [`ReleasePlan`](crate::release_plan::ReleasePlan)
//! (DESIGN-MEM-009, ADR-0025).
//!
//! `MapValuePlan` shares the exact same finite ownership graph as `ReleasePlan` so Map values and
//! all other native storage positions stay in lockstep without duplicating classification logic.

use avocet_hir::{HirEnum, Ty, ValueLayouts};

pub use crate::release_plan::{
    ReleaseClass, ReleaseId, ReleaseNode, ReleasePlan, ReleasePlanner, RuntimeRelease,
    UnsupportedRelease, native_callable_value,
};

/// Map value view of the common [`ReleasePlan`].
pub type MapValuePlan = ReleasePlan;

/// Rejection reason for a Map value type (alias of [`UnsupportedRelease`]).
pub type UnsupportedMapValue = UnsupportedRelease;

/// Whether `ty` is a supported native Map key type (`i64`, `bool`, or `str`).
pub fn is_supported_map_key(ty: &Ty) -> bool {
    matches!(ty, Ty::I64 | Ty::Bool | Ty::Str)
}

/// Map-facing planner delegating directly to the cached [`ReleasePlanner`].
pub struct MapValuePlanner<'a> {
    inner: ReleasePlanner<'a>,
}

impl<'a> MapValuePlanner<'a> {
    pub fn new(
        layouts: &'a ValueLayouts<'a>,
        enums: impl IntoIterator<Item = &'a HirEnum>,
    ) -> Self {
        Self {
            inner: ReleasePlanner::new(layouts, enums),
        }
    }

    pub fn plan(&self, ty: &Ty) -> Result<MapValuePlan, UnsupportedMapValue> {
        self.inner.plan(ty)
    }
}
