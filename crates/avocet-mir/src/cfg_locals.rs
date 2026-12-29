//! The local bindings of a CFG body, with lookups by ID and by name.

use std::cmp::Ordering;
use std::ops::{Deref, DerefMut};
use std::sync::OnceLock;

use avocet_hir::LocalId;
use serde::{Deserialize, Serialize};

use crate::cfg::MirCfgLocal;

/// The local bindings of a [`MirCfgBody`](crate::MirCfgBody), in declaration order.
///
/// Reads like a slice. Passes and backends look a binding up for almost every instruction, so
/// [`by_id`](Self::by_id) and [`by_name`](Self::by_name) search a sorted order built on the
/// first lookup instead of scanning the list. Every mutable access discards that order.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct MirCfgLocals {
    list: Vec<MirCfgLocal>,
    /// Positions in `list`, ordered by ID.
    #[serde(skip)]
    id_order: OnceLock<Vec<usize>>,
    /// Positions in `list`, ordered by name.
    #[serde(skip)]
    name_order: OnceLock<Vec<usize>>,
}

impl MirCfgLocals {
    /// The position of the binding `id`.
    pub fn position(&self, id: LocalId) -> Option<usize> {
        let order = self
            .id_order
            .get_or_init(|| self.sorted(|a, b| a.id.0.cmp(&b.id.0)));
        self.first(order, |local| local.id.0.cmp(&id.0))
    }

    /// The binding `id`.
    pub fn by_id(&self, id: LocalId) -> Option<&MirCfgLocal> {
        self.position(id).map(|at| &self.list[at])
    }

    /// The binding called `name` in this body (see [`MirCfgLocal::name`]).
    pub fn by_name(&self, name: &str) -> Option<&MirCfgLocal> {
        let order = self
            .name_order
            .get_or_init(|| self.sorted(|a, b| a.name.cmp(&b.name)));
        self.first(order, |local| local.name.as_str().cmp(name))
            .map(|at| &self.list[at])
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    fn sorted(&self, compare: impl Fn(&MirCfgLocal, &MirCfgLocal) -> Ordering) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.list.len()).collect();
        // Stable, so the first of equal bindings in the list stays the first in the order.
        order.sort_by(|&a, &b| compare(&self.list[a], &self.list[b]));
        order
    }

    fn first(&self, order: &[usize], compare: impl Fn(&MirCfgLocal) -> Ordering) -> Option<usize> {
        let at = *order.get(order.partition_point(|&at| compare(&self.list[at]).is_lt()))?;
        compare(&self.list[at]).is_eq().then_some(at)
    }
}

impl Deref for MirCfgLocals {
    type Target = [MirCfgLocal];

    fn deref(&self) -> &Self::Target {
        &self.list
    }
}

impl DerefMut for MirCfgLocals {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.id_order.take();
        self.name_order.take();
        &mut self.list
    }
}

impl From<Vec<MirCfgLocal>> for MirCfgLocals {
    fn from(list: Vec<MirCfgLocal>) -> Self {
        Self {
            list,
            ..Self::default()
        }
    }
}

impl FromIterator<MirCfgLocal> for MirCfgLocals {
    fn from_iter<I: IntoIterator<Item = MirCfgLocal>>(iter: I) -> Self {
        iter.into_iter().collect::<Vec<_>>().into()
    }
}

impl<'a> IntoIterator for &'a MirCfgLocals {
    type Item = &'a MirCfgLocal;
    type IntoIter = std::slice::Iter<'a, MirCfgLocal>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut MirCfgLocals {
    type Item = &'a mut MirCfgLocal;
    type IntoIter = std::slice::IterMut<'a, MirCfgLocal>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl PartialEq for MirCfgLocals {
    fn eq(&self, other: &Self) -> bool {
        self.list == other.list
    }
}

impl Eq for MirCfgLocals {}

impl std::fmt::Debug for MirCfgLocals {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.list.fmt(f)
    }
}
