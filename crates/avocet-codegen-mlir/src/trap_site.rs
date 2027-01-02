//! The source positions of the numeric traps (`E3020`, `E3021`, `E3024`, `E3025`) on their
//! operations. The LLVM and WASM emitters pass them to the trap functions.

use crate::dialect::{MlirAttr, MlirOp};
use crate::llvm_lower::generic_int_attr;

/// A 1-based line and column, or `(0, 0)` when they are not known.
pub(crate) type TrapSite = (u32, u32);

/// Gives the numeric checks among `ops` that have no position yet the one that `site` computes.
/// An expression lowered from the inside out thus keeps the positions of its parts.
pub(crate) fn set_trap_sites(ops: &mut [MlirOp], site: impl Fn() -> TrapSite) {
    let mut known = None;
    visit(ops, &mut || *known.get_or_insert_with(&site));
}

fn visit(ops: &mut [MlirOp], site: &mut dyn FnMut() -> TrapSite) {
    for op in ops {
        match op {
            MlirOp::AvocetAssert {
                site: at @ None, ..
            }
            | MlirOp::AvocetAssume {
                site: at @ None, ..
            } => *at = Some(site()),
            MlirOp::AvocetGeneric { op_name, attrs, .. }
                if matches!(
                    op_name.as_str(),
                    "avocet.checked_int"
                        | "avocet.checked_shift"
                        | "avocet.checked_clamp"
                        | "avocet.numeric_convert"
                        | "avocet.pool_new"
                        | "avocet.pool_with_capacity"
                        | "avocet.pool_insert"
                ) && !attrs.iter().any(|(key, _)| key == "line") =>
            {
                let (line, col) = site();
                attrs.push(("line".into(), MlirAttr::Int(line.into())));
                attrs.push(("col".into(), MlirAttr::Int(col.into())));
            }
            MlirOp::ScfIf {
                then_ops, else_ops, ..
            } => {
                visit(then_ops, site);
                visit(else_ops, site);
            }
            MlirOp::ScfFor { body_ops, .. } | MlirOp::AffineFor { body_ops, .. } => {
                visit(body_ops, site);
            }
            _ => {}
        }
    }
}

/// The position that [`set_trap_sites`] gave `op`.
pub(crate) fn trap_site(op: &MlirOp) -> TrapSite {
    match op {
        MlirOp::AvocetAssert { site, .. } | MlirOp::AvocetAssume { site, .. } => {
            site.unwrap_or_default()
        }
        MlirOp::AvocetGeneric { attrs, .. } => (
            generic_int_attr(attrs, "line") as u32,
            generic_int_attr(attrs, "col") as u32,
        ),
        _ => (0, 0),
    }
}
