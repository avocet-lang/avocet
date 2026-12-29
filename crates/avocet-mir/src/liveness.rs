//! The backward liveness fixed point that Perceus and escape analysis share.
//!
//! Each pass has its own variables and its own rule for what an instruction reads, and the
//! instructions change between the passes, so they share the solver and not a result.

use std::collections::{BTreeSet, VecDeque};

use crate::control_flow::ControlFlow;

/// The variables that a later instruction reads, at both ends of each block.
pub(crate) struct Liveness<K> {
    pub live_in: Vec<BTreeSet<K>>,
    /// Without the reads of the block's own terminator.
    pub live_out: Vec<BTreeSet<K>>,
}

/// `through_block` turns the set that is live on leaving a block into the one live on entering.
pub(crate) fn solve<K: Copy + Ord>(
    flow: &ControlFlow,
    through_block: impl Fn(usize, &mut BTreeSet<K>),
) -> Liveness<K> {
    let n = flow.blocks();
    let mut live_in = vec![BTreeSet::new(); n];
    let mut live_out = vec![BTreeSet::new(); n];
    // Last block first: most blocks precede their successors, so one visit is often enough.
    let mut pending: VecDeque<usize> = (0..n).rev().collect();
    let mut is_pending = vec![true; n];
    while let Some(block) = pending.pop_front() {
        is_pending[block] = false;
        let mut live: BTreeSet<K> = BTreeSet::new();
        for &succ in flow.successors(block) {
            live.extend(&live_in[succ]);
        }
        live_out[block].clone_from(&live);
        through_block(block, &mut live);
        if live != live_in[block] {
            live_in[block] = live;
            for &pred in flow.predecessors(block) {
                if !std::mem::replace(&mut is_pending[pred], true) {
                    pending.push_back(pred);
                }
            }
        }
    }
    Liveness { live_in, live_out }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Block `i` reads `reads[i]` after it writes `writes[i]`, except that a block which writes
    /// and reads the same variable reads it first.
    fn check(edges: &[(usize, usize)], writes: &[&[u8]], reads: &[&[u8]], live_in: &[&[u8]]) {
        let flow = ControlFlow::new(reads.len(), edges.iter().copied());
        let live = solve(&flow, |block, live| {
            for written in writes[block] {
                live.remove(written);
            }
            live.extend(reads[block]);
        });
        let expected: Vec<BTreeSet<u8>> = live_in
            .iter()
            .map(|live| live.iter().copied().collect())
            .collect();
        assert_eq!(live.live_in, expected);
        for (block, live_out) in live.live_out.iter().enumerate() {
            let out: BTreeSet<u8> = flow
                .successors(block)
                .iter()
                .flat_map(|&succ| &expected[succ])
                .copied()
                .collect();
            assert_eq!(live_out, &out, "bb{block}");
        }
    }

    #[test]
    fn a_value_is_live_from_its_write_to_its_last_read() {
        // A diamond: only one arm reads 2.
        check(
            &[(0, 1), (0, 2), (1, 3), (2, 3)],
            &[&[1, 2], &[], &[], &[]],
            &[&[], &[2], &[], &[1]],
            &[&[], &[1, 2], &[1], &[1]],
        );
        // Nested loops: the inner body reads 1, and the outer one reads 2 after the inner loop.
        check(
            &[(0, 1), (1, 2), (2, 3), (3, 2), (2, 4), (4, 1), (1, 5)],
            &[&[1, 2], &[], &[], &[], &[], &[]],
            &[&[], &[], &[], &[1], &[2], &[]],
            &[&[], &[1, 2], &[1, 2], &[1, 2], &[1, 2], &[]],
        );
        // The entry does not reach block 1, which still has its own live values.
        check(
            &[(1, 2)],
            &[&[], &[], &[]],
            &[&[], &[], &[7]],
            &[&[], &[7], &[7]],
        );
    }
}
