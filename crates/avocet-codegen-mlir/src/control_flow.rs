//! The [`ControlFlow`] of MLIR blocks, whose terminators name their targets by label.

use std::collections::HashMap;

use avocet_mir::ControlFlow;

use crate::dialect::MlirBlock;

/// The position of each block, by its label.
pub(crate) fn block_positions(blocks: &[MlirBlock]) -> HashMap<&str, usize> {
    blocks
        .iter()
        .enumerate()
        .map(|(at, block)| (block.label.as_str(), at))
        .collect()
}

/// The edges between `blocks`. A target that names no block has no edge; the verifier reports it.
pub(crate) fn control_flow(blocks: &[MlirBlock], positions: &HashMap<&str, usize>) -> ControlFlow {
    let edges = blocks.iter().enumerate().flat_map(|(from, block)| {
        block
            .terminator
            .targets()
            .filter_map(move |target| Some((from, *positions.get(target)?)))
    });
    ControlFlow::new(blocks.len(), edges)
}
