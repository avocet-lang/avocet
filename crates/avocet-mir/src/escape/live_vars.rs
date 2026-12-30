//! Which bindings and temporaries of a body are still read later.

use std::cell::OnceCell;
use std::collections::BTreeSet;

use super::{VarKey, exact_key, mark_spelled_receiver};
use crate::cfg::{MirCfgBody, MirInst, MirRvalue};
use crate::liveness;

/// The live variables of an unchanged body: one fixed point answers all questions of the pass.
/// The first question computes it, because most bodies have no allocation to ask about.
pub(super) struct LiveVars<'a> {
    body: &'a MirCfgBody,
    live_out: OnceCell<Vec<BTreeSet<VarKey>>>,
}

impl<'a> LiveVars<'a> {
    pub fn new(body: &'a MirCfgBody) -> Self {
        Self {
            body,
            live_out: OnceCell::new(),
        }
    }

    fn live_out(&self, block: usize) -> BTreeSet<VarKey> {
        let live_out = self.live_out.get_or_init(|| {
            let flow = self.body.control_flow();
            let live = liveness::solve(&flow, |block, live| {
                walk_back(self.body, block, 0, live, |_, _| {});
            });
            live.live_out
        });
        live_out[block].clone()
    }

    /// Calls `f` for every instruction of `block`, the last one first, with the variables live
    /// right after it.
    pub fn after_each(&self, block: usize, f: impl FnMut(&MirInst, &BTreeSet<VarKey>)) {
        walk_back(self.body, block, 0, &mut self.live_out(block), f);
    }

    /// The variables live right before the instruction `at` of `block`.
    pub fn before(&self, block: usize, at: usize) -> BTreeSet<VarKey> {
        let mut live = self.live_out(block);
        walk_back(self.body, block, at, &mut live, |_, _| {});
        live
    }
}

/// Takes `live` from the end of `block` back to right before its instruction `from`.
fn walk_back(
    body: &MirCfgBody,
    block: usize,
    from: usize,
    live: &mut BTreeSet<VarKey>,
    mut after: impl FnMut(&MirInst, &BTreeSet<VarKey>),
) {
    let bb = &body.blocks[block];
    bb.terminator
        .for_each_read_place(&mut |place| live.extend(exact_key(place)));
    for inst in bb.insts[from..].iter().rev() {
        after(inst, live);
        if let MirInst::Assign { place, .. } = inst
            && let Some(written) = exact_key(place)
        {
            live.remove(&written);
        }
        inst.for_each_read_place(&mut |place| live.extend(exact_key(place)));
        // A builtin method names its receiver in the callee, not among the arguments.
        if let MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } = inst
            && let MirRvalue::Call { callee, .. } = rvalue
            && let Some((receiver, _)) = callee.rsplit_once('.')
        {
            mark_spelled_receiver(receiver, body, live);
        }
    }
}

#[cfg(test)]
mod tests {
    use avocet_hir::{LocalId, Ty};

    use super::*;
    use crate::cfg::{BasicBlock, BlockId, MirCfgLocal, MirOperand, MirPlace, MirTerminator};

    /// The body is `out = x[prev[0]]`, `out = cur.len()`, `return out`. A missed read would let
    /// the next iteration of a loop overwrite the stack slot that the variable still points to.
    #[test]
    fn reads_inside_an_index_and_of_a_spelled_receiver_count() {
        let names = ["x", "prev", "cur", "out"];
        let place = |id: usize| MirPlace::Local {
            id: LocalId(id),
            name: names[id].to_string(),
        };
        let read = |place: MirPlace| MirOperand::Place(place);
        let index = |base: MirPlace, index: MirOperand| MirPlace::Index {
            base: Box::new(base),
            index: Box::new(index),
            site: (0, 0),
        };
        let assign = |rvalue: MirRvalue| MirInst::Assign {
            place: place(3),
            rvalue,
            span: Default::default(),
        };
        let nested = index(
            place(0),
            read(index(place(1), MirOperand::ConstInt("0".to_string()))),
        );
        let body = MirCfgBody {
            name: "f".to_string(),
            params: Vec::new(),
            locals: (0..names.len())
                .map(|id| MirCfgLocal {
                    id: LocalId(id),
                    name: names[id].to_string(),
                    ty: Ty::List(Box::new(Ty::I64)),
                    is_mut: true,
                    is_param: false,
                    stack_promoted: false,
                    borrowed: false,
                    inline_arg: false,
                })
                .collect(),
            return_type: Ty::Unit,
            temps: Vec::new(),
            blocks: vec![BasicBlock {
                id: BlockId(0),
                label: "entry".to_string(),
                insts: vec![
                    assign(MirRvalue::Use(read(nested))),
                    assign(MirRvalue::Call {
                        callee: "cur.len".to_string(),
                        args: Vec::new(),
                    }),
                ],
                terminator: MirTerminator::Return {
                    value: Some(read(place(3))),
                },
            }],
            elided_rc_pairs: 0,
            control_flow: Default::default(),
            source: Default::default(),
        };
        let live = LiveVars::new(&body);
        let keys = |ids: &[usize]| ids.iter().map(|&id| VarKey::Local(id)).collect();
        assert_eq!(live.before(0, 2), keys(&[3]));
        assert_eq!(live.before(0, 1), keys(&[2]));
        assert_eq!(live.before(0, 0), keys(&[0, 1, 2]));
        let mut after = Vec::new();
        live.after_each(0, |_, live| after.push(live.clone()));
        assert_eq!(after, [keys(&[3]), keys(&[2])]);
    }
}
