//! Promotion of a value to atomic reference counts (`kind = 00 -> 01`) when it crosses a task
//! boundary (RFC-0001 §4.2, ADR-0025 Q3).
//!
//! The compiler describes the captured type with a table of words, and the runtime walks the
//! value with it. The table is a graph: a recursive type refers back to its own node.
//!
//! | Node | Words |
//! | --- | --- |
//! | Leaf | `[0]`: only the header, for a string, a list of scalars or a runtime handle |
//! | List | `[1, child]`: every element is a pointer to a value of node `child` |
//! | Fields | `[2, count, (offset, child)...]`: the pointers at these byte offsets |
//! | Variants | `[3, count, fields...]`: the `Fields` node of each tag, or `0` for a tag without pointers |
//!
//! A node is named by the index of its first word, and the root is at index 0. `Variants` reads
//! the tag from the first word of the box. Null pointers (`none`) are skipped.
//!
//! - The walk does not stop at an atomic object. An object stays atomic when its task scope ends,
//!   and an update in place can then store thread-local children in it.
//! - A worklist replaces recursion, so deep values do not overflow the stack.
//! - An object with several references is visited once, so shared parts are not walked again.

use std::collections::HashSet;

use crate::alloc::header_ptr_const;
use crate::collections::list_elems_raw;
use crate::header::HeaderKind;

/// Node kinds of a promotion table.
pub const PROMOTE_LEAF: i64 = 0;
pub const PROMOTE_LIST: i64 = 1;
pub const PROMOTE_FIELDS: i64 = 2;
pub const PROMOTE_VARIANTS: i64 = 3;

/// Promotes `value` and everything it owns, and returns the number of objects that changed
/// from thread-local to atomic.
///
/// # Safety
/// `value` must be null or a live Avocet payload pointer, and `table` a promotion table of its
/// type. No other thread may count references to a thread-local part of the value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_promote_value(value: *mut u8, table: *const i64) -> usize {
    let word = |at: usize| unsafe { *table.add(at) };
    let mut promoted = 0;
    let mut visited = HashSet::new();
    let mut work = vec![(value, 0)];
    while let Some((object, node)) = work.pop() {
        if object.is_null() {
            continue;
        }
        // SAFETY: a non-null pointer of the walk is a live object, by the contract above.
        let header = unsafe { &*header_ptr_const(object) };
        if header.kind() == HeaderKind::StaticConst {
            continue;
        }
        promoted += usize::from(header.promote_to_atomic());
        let kind = word(node);
        if kind == PROMOTE_LEAF || (header.ref_count() > 0 && !visited.insert(object)) {
            continue;
        }
        if kind == PROMOTE_LIST {
            let child = word(node + 1) as usize;
            let elems = unsafe { list_elems_raw(object) };
            work.extend(elems.iter().map(|&elem| (elem as usize as *mut u8, child)));
            continue;
        }
        let fields = if kind == PROMOTE_VARIANTS {
            let tag = unsafe { *(object as *const i64) } as usize;
            debug_assert!(tag < word(node + 1) as usize);
            match word(node + 2 + tag) as usize {
                0 => continue,
                fields => fields,
            }
        } else {
            node
        };
        for field in 0..word(fields + 1) as usize {
            let offset = word(fields + 2 + 2 * field) as usize;
            let child = word(fields + 3 + 2 * field) as usize;
            work.push((unsafe { *(object.add(offset) as *const *mut u8) }, child));
        }
    }
    promoted
}
