//! Threads with a chosen stack size.
//!
//! The compiler walks its trees recursively. The parser limits how many levels a tree has
//! (`E1031`), and [`with_compiler_stack`] provides the stack that this many levels need.

use std::cell::Cell;
use std::panic::resume_unwind;
use std::thread::{Builder, scope};

/// Enough for a tree at the parser's limit in an unoptimized build. It is address space: the
/// system provides the memory only for the part that is used.
const COMPILER_STACK_BYTES: usize = 1 << 30;

/// The stack of a program: what its main thread has on Linux.
const PROGRAM_STACK_BYTES: usize = 8 << 20;

thread_local! {
    static HAS_COMPILER_STACK: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` on a thread with the stack that the compiler needs, and returns its result.
pub fn with_compiler_stack<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    with_stack(COMPILER_STACK_BYTES, || {
        HAS_COMPILER_STACK.set(true);
        f()
    })
}

/// Runs a compiled program: endless recursion in it would take long to fill the stack of the
/// compiler. A thread without that stack runs `f` itself.
pub fn with_program_stack<R: Send>(f: impl FnOnce() -> R + Send) -> R {
    if HAS_COMPILER_STACK.get() {
        with_stack(PROGRAM_STACK_BYTES, f)
    } else {
        f()
    }
}

/// Runs `f` on a thread with `bytes` of stack, or with less where the system does not provide
/// that much, and returns its result. A panic in `f` continues in the caller.
fn with_stack<R: Send>(mut bytes: usize, f: impl FnOnce() -> R + Send) -> R {
    let mut f = Some(f);
    while bytes >= 1 << 20 {
        let run = || f.take().map(|f| f());
        let done = scope(|s| {
            let thread = Builder::new()
                .name("avocet".to_string())
                .stack_size(bytes)
                .spawn_scoped(s, run)
                .ok()?;
            match thread.join() {
                Ok(result) => result,
                Err(panic) => resume_unwind(panic),
            }
        });
        if let Some(result) = done {
            return result;
        }
        bytes /= 2;
    }
    f.take().expect("no thread ran it")()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_on_the_requested_stack_and_passes_results_and_panics_on() {
        fn recurse(n: usize) -> usize {
            let block = std::hint::black_box([n; 128]);
            if n == 0 {
                0
            } else {
                recurse(n - 1) + block[0] / n
            }
        }
        assert_eq!(with_stack(64 << 20, || recurse(20_000)), 20_000);
        // More than any system has: falls back to a smaller stack.
        assert_eq!(with_stack(1 << 46, || 7), 7);
        let program =
            || std::thread::current().id() == with_program_stack(|| std::thread::current().id());
        assert!(program() && !with_compiler_stack(program));
        let panic = std::panic::catch_unwind(|| with_stack(1 << 20, || panic!("inner")));
        assert_eq!(*panic.unwrap_err().downcast::<&str>().unwrap(), "inner");
    }
}
