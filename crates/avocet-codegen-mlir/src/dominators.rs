//! Dominator tree of a function's CFG, shared by the verifier and the contract pass.

/// The dominator tree of a CFG whose entry is block 0.
///
/// Takes linear memory and answers [`dominates`](Self::dominates) in constant time. One set of
/// dominators per block would take quadratic time and memory in a function with many blocks.
pub(crate) struct Dominators {
    /// The immediate dominator of each reachable block; the entry is its own.
    idom: Vec<Option<usize>>,
    /// Each reachable block's preorder number in the tree and the last number in its subtree.
    subtree: Vec<(usize, usize)>,
    /// The reachable blocks, each before the blocks it dominates.
    parents_first: Vec<usize>,
}

impl Dominators {
    pub(crate) fn new(preds: &[Vec<usize>]) -> Self {
        let n = preds.len();
        let mut postorder = postorder(preds);
        let mut number = vec![0; n];
        for (at, &block) in postorder.iter().enumerate() {
            number[block] = at;
        }

        // Cooper, Harvey and Kennedy, "A Simple, Fast Dominance Algorithm": visit in reverse
        // postorder and intersect the predecessors' paths to the entry until nothing changes.
        let mut idom: Vec<Option<usize>> = vec![None; n];
        if n > 0 {
            idom[0] = Some(0);
        }
        let mut changed = true;
        while changed {
            changed = false;
            for &block in postorder.iter().rev().skip(1) {
                let mut known = preds[block].iter().copied().filter(|&p| idom[p].is_some());
                let Some(first) = known.next() else {
                    continue;
                };
                let new = known.fold(first, |mut a, mut b| {
                    while a != b {
                        if number[a] < number[b] {
                            a = idom[a].expect("a numbered dominator has a dominator");
                        } else {
                            b = idom[b].expect("a numbered dominator has a dominator");
                        }
                    }
                    a
                });
                if idom[block] != Some(new) {
                    idom[block] = Some(new);
                    changed = true;
                }
            }
        }

        // A dominator follows the blocks it dominates in postorder, so one pass sums the
        // subtree sizes and the reverse pass hands each child a range inside its parent's.
        let mut size = vec![1; n];
        for &block in &postorder {
            if let Some(parent) = idom[block].filter(|&parent| parent != block) {
                size[parent] += size[block];
            }
        }
        let mut subtree = vec![(0, 0); n];
        let mut next = vec![1; n];
        for &block in postorder.iter().rev() {
            let first = match idom[block].filter(|&parent| parent != block) {
                Some(parent) => {
                    let first = next[parent];
                    next[parent] += size[block];
                    first
                }
                None => 0,
            };
            subtree[block] = (first, first + size[block] - 1);
            next[block] = first + 1;
        }
        postorder.reverse();
        Self {
            idom,
            subtree,
            parents_first: postorder,
        }
    }

    /// The reachable blocks, each before the blocks it dominates.
    pub(crate) fn parents_first(&self) -> &[usize] {
        &self.parents_first
    }

    pub(crate) fn is_reachable(&self, block: usize) -> bool {
        self.idom[block].is_some()
    }

    /// The closest strict dominator of `block`; `None` for the entry and unreachable blocks.
    pub(crate) fn immediate(&self, block: usize) -> Option<usize> {
        self.idom[block].filter(|&parent| parent != block)
    }

    /// Whether every path from the entry to `block` passes through `by`. No path reaches an
    /// unreachable block, so every block dominates it.
    pub(crate) fn dominates(&self, by: usize, block: usize) -> bool {
        if !self.is_reachable(block) {
            return true;
        }
        let (first, last) = self.subtree[by];
        self.is_reachable(by) && (first..=last).contains(&self.subtree[block].0)
    }
}

/// The blocks reachable from the entry, each after its successors outside a cycle.
fn postorder(preds: &[Vec<usize>]) -> Vec<usize> {
    let n = preds.len();
    let mut succs = vec![Vec::new(); n];
    for (block, preds) in preds.iter().enumerate() {
        for &pred in preds {
            succs[pred].push(block);
        }
    }
    let mut order = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    let mut stack = Vec::new();
    if n > 0 {
        seen[0] = true;
        stack.push((0, 0));
    }
    while let Some((block, at)) = stack.pop() {
        let Some(&succ) = succs[block].get(at) else {
            order.push(block);
            continue;
        };
        stack.push((block, at + 1));
        if !std::mem::replace(&mut seen[succ], true) {
            stack.push((succ, 0));
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::Dominators;

    fn preds(n: usize, edges: &[(usize, usize)]) -> Vec<Vec<usize>> {
        let mut preds = vec![Vec::new(); n];
        for &(from, to) in edges {
            preds[to].push(from);
        }
        preds
    }

    /// The blocks the entry reaches when no path may enter `removed`.
    fn reached_without(n: usize, edges: &[(usize, usize)], removed: Option<usize>) -> Vec<bool> {
        let mut reached = vec![false; n];
        let mut stack = if removed == Some(0) { vec![] } else { vec![0] };
        while let Some(block) = stack.pop() {
            if !std::mem::replace(&mut reached[block], true) {
                stack.extend(
                    edges
                        .iter()
                        .filter(|&&(from, to)| from == block && Some(to) != removed)
                        .map(|&(_, to)| to),
                );
            }
        }
        reached
    }

    /// Compares every pair with the definition: `by` dominates `block` when removing `by` cuts
    /// `block` off from the entry.
    fn check(n: usize, edges: &[(usize, usize)]) {
        let dom = Dominators::new(&preds(n, edges));
        let reachable = reached_without(n, edges, None);
        for by in 0..n {
            let without = reached_without(n, edges, Some(by));
            for block in 0..n {
                assert_eq!(
                    dom.dominates(by, block),
                    !reachable[block] || (reachable[by] && !without[block]),
                    "bb{by} dominates bb{block} in {edges:?}"
                );
            }
        }
        for (block, &is_reachable) in reachable.iter().enumerate() {
            assert_eq!(dom.is_reachable(block), is_reachable, "{edges:?}");
            let at = |b| dom.parents_first().iter().position(|&other| other == b);
            assert_eq!(at(block).is_some(), is_reachable, "{edges:?}");
            assert!(dom.immediate(block).is_none_or(|by| at(by) < at(block)));
            let strict = (0..n).filter(|&by| by != block && dom.dominates(by, block));
            let closest = strict.max_by_key(|&by| (0..n).filter(|&d| dom.dominates(d, by)).count());
            assert_eq!(
                dom.immediate(block),
                closest.filter(|_| is_reachable),
                "immediate dominator of bb{block} in {edges:?}"
            );
        }
    }

    #[test]
    fn matches_the_definition_on_known_graphs() {
        check(1, &[]);
        // A self loop, a diamond, a loop with an early exit, and an unreachable predecessor.
        check(2, &[(0, 1), (1, 1)]);
        check(4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        check(5, &[(0, 1), (1, 2), (2, 1), (2, 3), (1, 4), (3, 4)]);
        check(4, &[(0, 1), (2, 1), (2, 3)]);
        // Irreducible: the cycle 1 <-> 2 has two entries.
        check(4, &[(0, 1), (0, 2), (1, 2), (2, 1), (2, 3)]);
    }

    #[test]
    fn matches_the_definition_on_random_graphs() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut random = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % below as u64) as usize
        };
        for _ in 0..500 {
            let n = 1 + random(12);
            let edges: Vec<_> = (0..random(2 * n + 1))
                .map(|_| (random(n), random(n)))
                .collect();
            check(n, &edges);
        }
    }

    /// Dominator sets for this chain would hold twenty billion entries.
    #[test]
    fn a_long_chain_takes_linear_memory() {
        let n = 200_000;
        let edges: Vec<_> = (1..n).map(|block| (block - 1, block)).collect();
        let dom = Dominators::new(&preds(n, &edges));
        assert!(dom.dominates(0, n - 1) && dom.dominates(n / 2, n - 1));
        assert!(!dom.dominates(n - 1, n / 2));
        assert_eq!(dom.immediate(n - 1), Some(n - 2));
    }
}
