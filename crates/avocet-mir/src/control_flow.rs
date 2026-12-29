//! The shape of a function's CFG and the analyses that depend on nothing else.

use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use crate::dominators::Dominators;

/// The edges between the blocks of one function, whose entry is block 0.
///
/// It knows no IR, so MIR bodies and MLIR functions share it. The dominator tree and the blocks
/// on cycles are computed on the first request.
pub struct ControlFlow {
    succs: Edges,
    preds: Edges,
    dominators: OnceLock<Dominators>,
    on_cycle: OnceLock<Vec<bool>>,
}

/// The neighbours of every block in one list, block after block.
struct Edges {
    /// Where the neighbours of each block start in `to`, and the end of the last ones.
    start: Vec<usize>,
    to: Vec<usize>,
}

impl Edges {
    /// Sorts `(block, neighbour)` pairs by block and keeps their order within a block.
    fn new(blocks: usize, pairs: impl Iterator<Item = (usize, usize)> + Clone) -> Self {
        let mut start = vec![0; blocks + 1];
        for (block, _) in pairs.clone() {
            start[block + 1] += 1;
        }
        for block in 0..blocks {
            start[block + 1] += start[block];
        }
        let mut next = start.clone();
        let mut to = vec![0; start[blocks]];
        for (block, neighbour) in pairs {
            to[next[block]] = neighbour;
            next[block] += 1;
        }
        Self { start, to }
    }

    fn of(&self, block: usize) -> &[usize] {
        &self.to[self.start[block]..self.start[block + 1]]
    }
}

impl ControlFlow {
    /// `edges` holds a `(from, to)` pair for each jump, so a block that names the same target
    /// twice is its predecessor twice. Edges to blocks that do not exist are left out.
    pub fn new(blocks: usize, edges: impl IntoIterator<Item = (usize, usize)>) -> Self {
        let edges: Vec<_> = existing(blocks, edges).collect();
        Self {
            succs: Edges::new(blocks, edges.iter().copied()),
            preds: Edges::new(blocks, edges.iter().map(|&(from, to)| (to, from))),
            dominators: OnceLock::new(),
            on_cycle: OnceLock::new(),
        }
    }

    pub fn blocks(&self) -> usize {
        self.succs.start.len() - 1
    }

    pub fn successors(&self, block: usize) -> &[usize] {
        self.succs.of(block)
    }

    pub fn predecessors(&self, block: usize) -> &[usize] {
        self.preds.of(block)
    }

    pub fn dominators(&self) -> &Dominators {
        self.dominators.get_or_init(|| Dominators::new(self))
    }

    /// For each block, whether some path leads from the block back to itself.
    pub fn blocks_on_cycles(&self) -> &[bool] {
        self.on_cycle.get_or_init(|| self.find_cycles())
    }

    /// Whether the function has exactly these edges, listed block after block.
    fn matches(&self, blocks: usize, edges: impl IntoIterator<Item = (usize, usize)>) -> bool {
        let known = (0..self.blocks())
            .flat_map(|block| self.successors(block).iter().map(move |&to| (block, to)));
        self.blocks() == blocks && known.eq(existing(blocks, edges))
    }

    /// A block is on a cycle when it shares its strongly connected component with another block
    /// or jumps to itself. Tarjan's algorithm finds the components in one traversal, with a
    /// stack of its own because a long function has a path as long as its block list.
    fn find_cycles(&self) -> Vec<bool> {
        let n = self.blocks();
        let mut on_cycle = vec![false; n];
        // The visit order of each block, and the earliest open block its subtree reaches.
        let mut order: Vec<Option<usize>> = vec![None; n];
        let mut reach = vec![0; n];
        // Visited blocks whose component is not complete yet.
        let mut open = Vec::new();
        let mut is_open = vec![false; n];
        let mut visited = 0;
        for root in 0..n {
            if order[root].is_some() {
                continue;
            }
            // Each block on the current path, with its successors left to follow.
            let mut path = vec![(root, self.successors(root).iter())];
            while let Some((block, succs)) = path.last_mut() {
                let block = *block;
                if order[block].is_none() {
                    order[block] = Some(visited);
                    reach[block] = visited;
                    visited += 1;
                    open.push(block);
                    is_open[block] = true;
                }
                if let Some(&succ) = succs.next() {
                    match order[succ] {
                        None => path.push((succ, self.successors(succ).iter())),
                        Some(at) if is_open[succ] => {
                            reach[block] = reach[block].min(at);
                            on_cycle[block] |= succ == block;
                        }
                        Some(_) => {}
                    }
                    continue;
                }
                path.pop();
                if let Some(&(parent, _)) = path.last() {
                    reach[parent] = reach[parent].min(reach[block]);
                }
                if order[block] == Some(reach[block]) {
                    let is_single = open.last() == Some(&block);
                    while let Some(member) = open.pop() {
                        is_open[member] = false;
                        on_cycle[member] |= !is_single;
                        if member == block {
                            break;
                        }
                    }
                }
            }
        }
        on_cycle
    }
}

fn existing(
    blocks: usize,
    edges: impl IntoIterator<Item = (usize, usize)>,
) -> impl Iterator<Item = (usize, usize)> {
    edges
        .into_iter()
        .filter(move |&(from, to)| from < blocks && to < blocks)
}

/// The [`ControlFlow`] a body computed last, shared by the passes that ask for it.
///
/// A pass that changes the blocks reports nothing: every request compares the edges, so a stale
/// result is never handed out and a change to instructions alone keeps it. The cache is no part
/// of the body's value: it takes no part in equality and is not serialized.
#[derive(Default)]
pub struct ControlFlowCache(Mutex<Option<Arc<ControlFlow>>>);

impl ControlFlowCache {
    pub(crate) fn get<I>(&self, blocks: usize, edges: impl Fn() -> I) -> Arc<ControlFlow>
    where
        I: IntoIterator<Item = (usize, usize)>,
    {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match &*last {
            Some(flow) if flow.matches(blocks, edges()) => flow.clone(),
            _ => last
                .insert(Arc::new(ControlFlow::new(blocks, edges())))
                .clone(),
        }
    }
}

impl Clone for ControlFlowCache {
    fn clone(&self) -> Self {
        let last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        Self(Mutex::new(last.clone()))
    }
}

impl PartialEq for ControlFlowCache {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for ControlFlowCache {}

impl std::fmt::Debug for ControlFlowCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ControlFlowCache")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A function of another module has a signature and no blocks.
    #[test]
    fn a_function_without_blocks_has_no_flow() {
        let flow = ControlFlow::new(0, [(0, 0)]);
        assert_eq!(flow.blocks(), 0);
        assert!(flow.blocks_on_cycles().is_empty());
        assert!(flow.dominators().parents_first().is_empty());
        assert!(flow.matches(0, []));
    }
}
