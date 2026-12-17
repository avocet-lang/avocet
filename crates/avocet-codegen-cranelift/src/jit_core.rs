//! `std.core` / `std.collections` / `std.arena` constants shared across Cranelift codegen.
//!
//! - Built-in `str`, number, and list methods map to entries of `avocet_rt::CORE_FNS`
//!   (`s.trim()` → `avocet_str_trim`) in the native CFG emitter.
//! - `std.arena.Pool<T>` is a runtime object (`avocet_arena_*`); `Id<T>` is the packed 64-bit
//!   handle `(generation << 32) | index`. Generations start at 1, so a valid `Id` is never 0
//!   and `Id<T>?` uses 0 for `none` with no box (see `jit_ffi::is_niche_optional`).

pub(crate) const ARENA_POOL: &str = "std.arena.Pool";
pub(crate) const ARENA_ID: &str = "std.arena.Id";
