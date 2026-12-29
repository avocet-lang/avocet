//! Which values a task can capture, and the table with which the runtime promotes them to atomic
//! reference counts (ADR-0025 Q3, `avocet_promote_value`).
//!
//! A type that can be released is not always one that tasks can share: the runtime counts the
//! references inside maps, pools, function values and Python objects for one thread only.

use avocet_hir::Ty;

use crate::release_plan::{ReleaseClass, ReleaseId, ReleasePlan, RuntimeRelease};

/// Node kinds of the table, as in `avocet_rt::promote`, which documents the format.
const LEAF: i64 = 0;
const LIST: i64 = 1;
const FIELDS: i64 = 2;
const VARIANTS: i64 = 3;

/// The promotion table of a value with this plan: `[0]` when only its own header is promoted,
/// and empty when it holds no reference. The error is the part that tasks cannot share.
pub fn capture_table(plan: &ReleasePlan) -> Result<Vec<i64>, &Ty> {
    let root = plan.root();
    if matches!(root.release, ReleaseClass::Trivial) {
        // The runtime keeps each capture in one word.
        return if root.layout.size <= 8 {
            Ok(Vec::new())
        } else {
            Err(&root.ty)
        };
    }
    let mut table = Table {
        plan,
        words: Vec::new(),
        nodes: vec![None; plan.nodes.len()],
    };
    table.node(plan.root)?;
    Ok(table.words)
}

struct Table<'a> {
    plan: &'a ReleasePlan,
    words: Vec<i64>,
    /// The first word of each node that has one.
    nodes: Vec<Option<usize>>,
}

impl<'a> Table<'a> {
    fn managed(&self, id: ReleaseId) -> bool {
        !matches!(self.plan.nodes[id].release, ReleaseClass::Trivial)
    }

    /// The index of node `id`, written on first use. A recursive type finds itself in `nodes`.
    fn node(&mut self, id: ReleaseId) -> Result<usize, &'a Ty> {
        if let Some(at) = self.nodes[id] {
            return Ok(at);
        }
        let at = self.words.len();
        self.nodes[id] = Some(at);
        let node = &self.plan.nodes[id];
        match &node.release {
            ReleaseClass::Runtime(
                RuntimeRelease::String
                | RuntimeRelease::Network
                | RuntimeRelease::Database
                | RuntimeRelease::Tensor,
            ) => self.words.push(LEAF),
            ReleaseClass::Runtime(
                RuntimeRelease::Map
                | RuntimeRelease::Closure
                | RuntimeRelease::Pool
                | RuntimeRelease::PythonObject
                | RuntimeRelease::PythonError,
            ) => return Err(&node.ty),
            ReleaseClass::List(elem) if self.managed(*elem) => {
                self.words.extend([LIST, 0]);
                self.words[at + 1] = self.node(*elem)? as i64;
            }
            ReleaseClass::Product { fields } if fields.iter().any(|f| self.managed(f.1)) => {
                self.fields(fields)?;
            }
            ReleaseClass::Variant { variants }
                if variants
                    .iter()
                    .flat_map(|v| &v.fields)
                    .any(|f| self.managed(f.1)) =>
            {
                self.words.extend([VARIANTS, variants.len() as i64]);
                self.words.resize(at + 2 + variants.len(), 0);
                for (tag, variant) in variants.iter().enumerate() {
                    if variant.fields.iter().any(|f| self.managed(f.1)) {
                        self.words[at + 2 + tag] = self.words.len() as i64;
                        self.fields(&variant.fields)?;
                    }
                }
            }
            ReleaseClass::Trivial
            | ReleaseClass::List(_)
            | ReleaseClass::Product { .. }
            | ReleaseClass::Variant { .. } => self.words.push(LEAF),
        }
        Ok(at)
    }

    /// A `FIELDS` node with the managed fields, at the end of the table.
    fn fields(&mut self, fields: &'a [(usize, ReleaseId)]) -> Result<(), &'a Ty> {
        let at = self.words.len();
        let managed: Vec<_> = fields.iter().filter(|f| self.managed(f.1)).collect();
        self.words.extend([FIELDS, managed.len() as i64]);
        for (offset, _) in &managed {
            self.words.extend([*offset as i64, 0]);
        }
        for (index, (_, child)) in managed.into_iter().enumerate() {
            self.words[at + 3 + 2 * index] = self.node(*child)? as i64;
        }
        Ok(())
    }
}
