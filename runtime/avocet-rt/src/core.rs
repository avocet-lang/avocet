//! `std.core` / `std.collections` runtime entry points (Week 49).
//!
//! String, formatting, list, and `std.arena` primitives that the Cranelift JIT and AOT backends call for the
//! built-in methods on `str` and `[T]`. Higher-order list methods (`map`, `filter`, `sort_by`,
//! ...) need no runtime support: the type checker expands them into loops.
//!
//! Conventions:
//! - Strings use the heap string layout of [`crate::collections`] (`len` word, UTF-8 bytes, NUL).
//!   Offsets are **byte** offsets, like `s.len`. Slicing snaps to the previous UTF-8 character
//!   boundary so the result is always valid UTF-8.
//! - Lists hold 8-byte boxed elements: integers and `bool` as `i64`, `f64` as its bit pattern,
//!   `f32` as its zero-extended 32-bit pattern, and heap values as pointers.
//! - Functions that answer "is there a value" return `-1` / `0` sentinels; the checker turns
//!   them into `T?` so no `Option` boxes cross the ABI.
//!
//! [`CORE_FNS`] is the single table the code generators use to register (JIT) or import (AOT)
//! these symbols; [`crate::aot::force_link`] keeps every entry in the static runtime.

use crate::alloc::avocet_cow_record;
use crate::json::{avocet_json_decode, avocet_json_encode};
use std::cmp::Ordering;
use std::ptr;

use crate::arena::{
    avocet_arena_clear, avocet_arena_contains, avocet_arena_copy_v1, avocet_arena_cow_owned_v1,
    avocet_arena_drop, avocet_arena_get_owned_v1, avocet_arena_insert_owned_v1, avocet_arena_len,
    avocet_arena_new_v1, avocet_arena_remove_owned_v1, avocet_arena_replace_owned_v1,
    avocet_arena_set_word_v1,
};
use crate::collections::{
    AvocetList, avocet_cow_list, avocet_list_copy, avocet_list_insert_bytes, avocet_list_len,
    avocet_list_new_layout, avocet_list_push_bytes, avocet_list_remove_bytes,
    avocet_par_alloc_list, avocet_str_bytes, avocet_str_new, avocet_tagged_field,
    avocet_tagged_tag, list_elems_raw, read_elem_bits,
};
use crate::sys::media::{avocet_mime_from_extension, avocet_url_parse};
use crate::sys::{
    avocet_duration_fmt, avocet_fs_append_text, avocet_fs_copy, avocet_fs_create_dir,
    avocet_fs_current_dir, avocet_fs_exists, avocet_fs_file_size, avocet_fs_is_dir,
    avocet_fs_is_file, avocet_fs_list_dir, avocet_fs_modified_ms, avocet_fs_read_lines,
    avocet_fs_read_text, avocet_fs_remove_dir, avocet_fs_remove_dir_all, avocet_fs_remove_file,
    avocet_fs_rename, avocet_fs_temp_dir, avocet_fs_write_text, avocet_path_components,
    avocet_path_extension, avocet_path_file_name, avocet_path_is_absolute, avocet_path_join,
    avocet_path_normalize, avocet_path_parent, avocet_path_separator, avocet_path_stem,
    avocet_path_to_native, avocet_path_with_extension, avocet_time_now_ns, avocet_time_sleep_ns,
    avocet_time_unix_ms,
};
use crate::sys::{
    avocet_env_args, avocet_env_var, avocet_fs_read_text_async, avocet_fs_rename_new,
    avocet_fs_write_new, avocet_fs_write_text_async, avocet_io_eprint, avocet_io_eprintln,
    avocet_io_read_line, avocet_process_exit,
};
use crate::sys::{avocet_fs_read_bytes, avocet_fs_write_bytes};

/// ABI class of a [`CORE_FNS`] parameter or return value.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CoreAbi {
    /// 64-bit integer, `bool`, or pointer.
    I64,
    /// 32-bit status code.
    I32,
    /// 64-bit float.
    F64,
}

/// One runtime entry point: its symbol, address, and signature.
#[derive(Copy, Clone, Debug)]
pub struct CoreFnDesc {
    pub name: &'static str,
    pub addr: *const u8,
    pub params: &'static [CoreAbi],
    pub ret: Option<CoreAbi>,
}

// SAFETY: `addr` is the address of a `fn` item; it is never dereferenced as data.
unsafe impl Sync for CoreFnDesc {}

use crate::callback::{
    avocet_callback_dispatch, avocet_callback_new, avocet_callback_poll, avocet_callback_release,
    avocet_callback_sync,
};
use crate::collections::{
    avocet_list_drop_closures, avocet_list_drop_optional_str_lists, avocet_list_drop_sized,
    avocet_list_drop_str_pairs, avocet_list_drop_with_drop_at, avocet_optional_str_drop,
};
use crate::promote::avocet_promote_list;
use crate::python::{avocet_py_error_drop, avocet_py_object_drop};
use crate::task::{
    avocet_task_await_words, avocet_task_cancel_siblings, avocet_task_current_cancelled,
    avocet_task_last_run_completed, avocet_task_restore_trap, avocet_task_run,
    avocet_task_scope_cancel, avocet_task_scope_close, avocet_task_scope_enter,
    avocet_task_spawn_words, avocet_task_take_trap, avocet_task_timeout_message,
    avocet_task_timeout_words,
};
use crate::values::{
    avocet_closure_drop, avocet_closure_entry, avocet_closure_env_v1, avocet_closure_new_v1,
    avocet_map_contains_v1, avocet_map_copy_v1, avocet_map_cow_owned_v1, avocet_map_drop_v1,
    avocet_map_get_owned_v1, avocet_map_insert_owned_v1, avocet_map_iter_begin_v1,
    avocet_map_iter_end_v1, avocet_map_iter_next_v1, avocet_map_iter_state_size_v1,
    avocet_map_keys_v1, avocet_map_len, avocet_map_lookup_borrowed_v1, avocet_map_new_v1,
    avocet_map_remove_owned_v1,
};
#[cfg(not(target_family = "wasm"))]
use crate::{
    db::*,
    net::{http::*, *},
    process::avocet_process_run,
    python::{avocet_tensor_from_dlpack, avocet_tensor_to_dlpack},
    tensor::*,
};
use CoreAbi::I32;
use CoreAbi::{F64, I64};

macro_rules! core_fns {
    ($( $(#[$attr:meta])* $name:ident ( $($p:ident),* ) $(-> $r:ident)? ;)*) => {
        /// Every `std.core` / `std.collections` runtime entry point.
        pub static CORE_FNS: &[CoreFnDesc] = &[
            $( $(#[$attr])* CoreFnDesc {
                name: stringify!($name),
                addr: $name as *const u8,
                params: &[$($p),*],
                ret: core_fns!(@ret $($r)?),
            }, )*
        ];
    };
    (@ret) => { None };
    (@ret $r:ident) => { Some($r) };
}

core_fns! {
    avocet_list_insert_bytes(I64, I64, I64, I64) -> I64;
    avocet_list_remove_bytes(I64, I64, I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_drop(I64);
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_from_list(I64, I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_from_dlpack(I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_to_dlpack(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_shape(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_device_type(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_device_id(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_to_list(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_to_cuda(I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_to_cpu(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_add(I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_tensor_matmul(I64, I64) -> I64;
    avocet_list_drop_optional_str_lists(I64);
    avocet_list_drop_str_pairs(I64);
    avocet_list_drop_sized(I64, I64, I64);
    avocet_list_drop_with_drop_at(I64, I64);
    avocet_list_drop_closures(I64);
    avocet_optional_str_drop(I64);
    #[cfg(not(target_family = "wasm"))]
    avocet_db_drop(I64);
    #[cfg(not(target_family = "wasm"))]
    avocet_db_sqlite(I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_db_postgres(I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_db_acquire(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_db_release(I64);
    #[cfg(not(target_family = "wasm"))]
    avocet_db_begin(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_db_conn_query(I64, I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_db_tx_query(I64, I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_db_insert(I64, I64, I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_db_commit(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_db_rollback(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_net_drop(I64);
    #[cfg(not(target_family = "wasm"))]
    avocet_net_connect(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_net_connect_tls(I64, I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_net_listen(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_net_listen_tls(I64, I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_net_accept(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_net_address(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_net_read(I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_net_write(I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_get_text(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_get_json(I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_request(I64, I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_request_with_options(I64, I64, I64, I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_listen(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_address(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_listen_tls(I64, I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_accept(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_method(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_target(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_body(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_protocol(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_respond(I64, I64, I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_http_respond_with_content_type(I64, I64, I64, I64) -> I64;
    avocet_http_request_bytes(I64, I64, I64, I64) -> I64;
    avocet_http_request_bytes_with_options(I64, I64, I64, I64, I64, I64) -> I64;
    avocet_http_body_bytes(I64) -> I64;
    avocet_http_headers(I64) -> I64;
    avocet_http_respond_bytes(I64, I64, I64, I64) -> I64;
    avocet_callback_new(I64, I64) -> I64;
    avocet_callback_release(I64);
    avocet_callback_sync(I64, I64, I64, I64);
    avocet_callback_dispatch(I64, I64, I64, I64, I64, I64);
    avocet_callback_poll() -> I64;
    avocet_py_error_drop(I64);
    avocet_py_object_drop(I64);
    avocet_map_len(I64) -> I64;
    avocet_map_new_v1(I32, I64, I64) -> I32;
    avocet_map_insert_owned_v1(I64, I64, I64) -> I32;
    avocet_map_get_owned_v1(I64, I64, I64, I64) -> I32;
    avocet_map_contains_v1(I64, I64) -> I64;
    avocet_map_iter_state_size_v1() -> I64;
    avocet_map_iter_begin_v1(I64, I64) -> I32;
    avocet_map_iter_next_v1(I64, I64, I64, I64, I64, I64) -> I32;
    avocet_map_iter_end_v1(I64);
    avocet_map_lookup_borrowed_v1(I64, I64, I64, I64, I64, I64) -> I32;
    avocet_map_remove_owned_v1(I64, I64, I64, I64) -> I32;
    avocet_map_keys_v1(I64, I64) -> I64;
    avocet_map_copy_v1(I64, I64) -> I32;
    avocet_map_cow_owned_v1(I64, I64) -> I32;
    avocet_map_drop_v1(I64);
    avocet_closure_new_v1(I64, I64, I64) -> I64;
    avocet_closure_entry(I64) -> I64;
    avocet_closure_env_v1(I64) -> I64;
    avocet_closure_drop(I64);
    avocet_task_run(I64, I64) -> I64;
    avocet_task_last_run_completed() -> I64;
    avocet_task_current_cancelled() -> I64;
    avocet_task_scope_enter() -> I64;
    avocet_task_scope_close(I64) -> I64;
    avocet_task_scope_cancel(I64);
    avocet_task_spawn_words(I64, I64, I64, I64, I64) -> I64;
    avocet_task_await_words(I64, I64) -> I64;
    avocet_task_timeout_words(I64, I64, I64, I64) -> I64;
    avocet_task_timeout_message() -> I64;
    avocet_task_cancel_siblings();
    avocet_task_take_trap() -> I64;
    avocet_task_restore_trap(I64);
    avocet_promote_list(I64, I64) -> I64;
    avocet_fs_read_text_async(I64) -> I64;
    avocet_fs_write_text_async(I64, I64) -> I64;
    avocet_str_ends_with(I64, I64) -> I64;
    avocet_str_trim(I64) -> I64;
    avocet_str_trim_start(I64) -> I64;
    avocet_str_trim_end(I64) -> I64;
    avocet_str_to_upper(I64) -> I64;
    avocet_str_to_lower(I64) -> I64;
    avocet_str_find(I64, I64) -> I64;
    avocet_str_replace(I64, I64, I64) -> I64;
    avocet_str_repeat(I64, I64) -> I64;
    avocet_str_split(I64, I64) -> I64;
    avocet_str_lines(I64) -> I64;
    avocet_str_chars(I64) -> I64;
    avocet_str_utf8_byte(I64, I64) -> I64;
    avocet_str_utf8_char(I64, I64) -> I64;
    avocet_str_slice(I64, I64, I64) -> I64;
    avocet_str_cmp(I64, I64) -> I64;
    avocet_str_is_int(I64) -> I64;
    avocet_str_to_int(I64) -> I64;
    avocet_str_is_float(I64) -> I64;
    avocet_str_to_float(I64) -> F64;
    avocet_str_pad_left(I64, I64, I64) -> I64;
    avocet_str_pad_right(I64, I64, I64) -> I64;
    avocet_str_join(I64, I64) -> I64;
    avocet_f64_to_fixed(F64, I64) -> I64;
    avocet_list_sorted_i64(I64) -> I64;
    avocet_list_sorted_u64(I64) -> I64;
    avocet_list_sorted_f64(I64) -> I64;
    avocet_list_sorted_f32(I64) -> I64;
    avocet_list_sorted_str(I64) -> I64;
    avocet_list_reversed(I64) -> I64;
    avocet_list_slice(I64, I64, I64) -> I64;
    avocet_list_concat(I64, I64) -> I64;
    avocet_list_eq(I64, I64, I64) -> I64;
    avocet_fmt_i64(I64, I64) -> I64;
    avocet_fmt_u64(I64, I64) -> I64;
    avocet_fmt_f64(F64, I64) -> I64;
    avocet_fmt_str(I64, I64) -> I64;
    avocet_arena_new_v1(I64, I64, I64) -> I32;
    avocet_arena_insert_owned_v1(I64, I64, I64) -> I32;
    avocet_arena_contains(I64, I64, I64) -> I64;
    avocet_arena_get_owned_v1(I64, I64, I64, I64) -> I32;
    avocet_arena_replace_owned_v1(I64, I64, I64, I64) -> I32;
    avocet_arena_set_word_v1(I64, I64, I64, I64) -> I32;
    avocet_arena_remove_owned_v1(I64, I64, I64, I64) -> I32;
    avocet_arena_len(I64) -> I64;
    avocet_arena_clear(I64);
    avocet_arena_drop(I64);
    avocet_arena_copy_v1(I64, I64) -> I32;
    avocet_arena_cow_owned_v1(I64, I64) -> I32;
    avocet_list_copy(I64) -> I64;
    avocet_cow_record(I64, I64, I64) -> I64;
    avocet_cow_list(I64, I64) -> I64;
    avocet_json_encode(I64, I64) -> I64;
    avocet_json_decode(I64, I64) -> I64;
    // Week 50 `std.fs` / `std.path` / `std.time` (`crate::sys`).
    avocet_fs_read_text(I64) -> I64;
    avocet_fs_read_bytes(I64) -> I64;
    avocet_fs_write_bytes(I64, I64) -> I64;
    avocet_url_parse(I64) -> I64;
    avocet_mime_from_extension(I64) -> I64;
    avocet_fs_read_lines(I64) -> I64;
    avocet_fs_write_text(I64, I64) -> I64;
    avocet_fs_write_new(I64, I64) -> I64;
    avocet_fs_append_text(I64, I64) -> I64;
    avocet_fs_exists(I64) -> I64;
    avocet_fs_is_file(I64) -> I64;
    avocet_fs_is_dir(I64) -> I64;
    avocet_fs_create_dir(I64) -> I64;
    avocet_fs_list_dir(I64) -> I64;
    avocet_fs_file_size(I64) -> I64;
    avocet_fs_modified_ms(I64) -> I64;
    avocet_fs_copy(I64, I64) -> I64;
    avocet_fs_rename(I64, I64) -> I64;
    avocet_fs_rename_new(I64, I64) -> I64;
    avocet_fs_remove_file(I64) -> I64;
    avocet_fs_remove_dir(I64) -> I64;
    avocet_fs_remove_dir_all(I64) -> I64;
    avocet_fs_temp_dir() -> I64;
    avocet_fs_current_dir() -> I64;
    avocet_path_join(I64, I64) -> I64;
    avocet_path_normalize(I64) -> I64;
    avocet_path_is_absolute(I64) -> I64;
    avocet_path_parent(I64) -> I64;
    avocet_path_file_name(I64) -> I64;
    avocet_path_stem(I64) -> I64;
    avocet_path_extension(I64) -> I64;
    avocet_path_with_extension(I64, I64) -> I64;
    avocet_path_components(I64) -> I64;
    avocet_path_to_native(I64) -> I64;
    avocet_path_separator() -> I64;
    avocet_time_now_ns() -> I64;
    avocet_time_unix_ms() -> I64;
    avocet_time_sleep_ns(I64) -> I64;
    avocet_duration_fmt(I64) -> I64;
    // `std.env` / `std.io` / `std.process` (`crate::sys`).
    avocet_env_args() -> I64;
    avocet_env_var(I64) -> I64;
    avocet_io_eprint(I64) -> I64;
    avocet_io_eprintln(I64) -> I64;
    avocet_io_read_line() -> I64;
    avocet_process_exit(I64) -> I64;
    #[cfg(not(target_family = "wasm"))]
    avocet_process_run(I64, I64, I64, I64, I64) -> I64;
}

/// Looks up a [`CORE_FNS`] entry by symbol name.
pub fn core_fn_index(name: &str) -> Option<usize> {
    CORE_FNS.iter().position(|f| f.name == name)
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// Borrows an Avocet string as `&str`. Heap strings are always valid UTF-8; foreign bytes that
/// are not fall back to an empty string rather than undefined behavior.
unsafe fn as_str<'a>(s: *const u8) -> &'a str {
    std::str::from_utf8(unsafe { avocet_str_bytes(s) }).unwrap_or("")
}

fn new_str(s: &str) -> *mut u8 {
    unsafe { avocet_str_new(s.as_ptr(), s.len()) }
}

pub(crate) fn new_list(items: &[i64]) -> *mut u8 {
    let list = avocet_par_alloc_list(items.len());
    if !items.is_empty() {
        // `avocet_par_alloc_list` sizes the buffer to exactly `items.len()` elements.
        unsafe {
            let data = (*(list as *const AvocetList)).data;
            ptr::copy_nonoverlapping(items.as_ptr(), data, items.len());
        }
    }
    list
}

fn new_str_list<'a>(parts: impl Iterator<Item = &'a str>) -> *mut u8 {
    let ptrs: Vec<i64> = parts.map(|p| new_str(p) as i64).collect();
    new_list(&ptrs)
}

/// Largest char boundary of `s` that is `<= i` (after clamping `i` to `0..=s.len()`).
fn floor_boundary(s: &str, i: i64) -> usize {
    let mut i = i.clamp(0, s.len() as i64) as usize;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn fill_char(fill: &str) -> char {
    fill.chars().next().unwrap_or(' ')
}

// ---------------------------------------------------------------------------------------------
// Strings
// ---------------------------------------------------------------------------------------------

/// `s.ends_with(suffix)`.
///
/// # Safety
/// Both arguments must be null or valid Avocet strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_ends_with(s: *const u8, suffix: *const u8) -> i64 {
    let (s, suffix) = unsafe { (avocet_str_bytes(s), avocet_str_bytes(suffix)) };
    i64::from(s.ends_with(suffix))
}

/// `s.trim()`: removes leading and trailing Unicode whitespace.
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_trim(s: *const u8) -> *mut u8 {
    new_str(unsafe { as_str(s) }.trim())
}

/// `s.trim_start()`.
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_trim_start(s: *const u8) -> *mut u8 {
    new_str(unsafe { as_str(s) }.trim_start())
}

/// `s.trim_end()`.
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_trim_end(s: *const u8) -> *mut u8 {
    new_str(unsafe { as_str(s) }.trim_end())
}

/// `s.to_upper()` (full Unicode case mapping).
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_to_upper(s: *const u8) -> *mut u8 {
    new_str(&unsafe { as_str(s) }.to_uppercase())
}

/// `s.to_lower()` (full Unicode case mapping).
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_to_lower(s: *const u8) -> *mut u8 {
    new_str(&unsafe { as_str(s) }.to_lowercase())
}

/// Byte offset of the first occurrence of `needle` in `s`, or `-1` (`s.find(needle)`).
///
/// # Safety
/// Both arguments must be null or valid Avocet strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_find(s: *const u8, needle: *const u8) -> i64 {
    let (s, needle) = unsafe { (as_str(s), as_str(needle)) };
    s.find(needle).map_or(-1, |i| i as i64)
}

/// `s.replace(from, to)`: replaces every occurrence. An empty `from` returns a copy of `s`.
///
/// # Safety
/// All arguments must be null or valid Avocet strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_replace(
    s: *const u8,
    from: *const u8,
    to: *const u8,
) -> *mut u8 {
    let (s, from, to) = unsafe { (as_str(s), as_str(from), as_str(to)) };
    if from.is_empty() {
        return new_str(s);
    }
    new_str(&s.replace(from, to))
}

/// `s.repeat(n)`; `n <= 0` gives the empty string.
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_repeat(s: *const u8, n: i64) -> *mut u8 {
    let s = unsafe { as_str(s) };
    new_str(&s.repeat(usize::try_from(n).unwrap_or(0)))
}

/// `s.split(sep)` → `[str]`. An empty separator splits into characters.
///
/// # Safety
/// Both arguments must be null or valid Avocet strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_split(s: *const u8, sep: *const u8) -> *mut u8 {
    let (s, sep) = unsafe { (as_str(s), as_str(sep)) };
    if sep.is_empty() {
        return chars_list(s);
    }
    new_str_list(s.split(sep))
}

/// `s.lines()` → `[str]`, splitting on `\n` and dropping a trailing `\r` from each line.
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_lines(s: *const u8) -> *mut u8 {
    new_str_list(unsafe { as_str(s) }.lines())
}

/// `s.chars()` → `[str]` of one-character strings.
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_chars(s: *const u8) -> *mut u8 {
    chars_list(unsafe { as_str(s) })
}

/// Reads the byte at the checked cursor of a compiler-generated UTF-8 loop.
///
/// # Safety
/// `s` must be a live string and `offset` must be in bounds.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_utf8_byte(s: *const u8, offset: usize) -> i64 {
    i64::from(unsafe { avocet_str_bytes(s) }[offset])
}

/// Copies a single scalar into an owned string without materializing a list.
///
/// # Safety
/// `s` must be a live UTF-8 string and `offset` must point to a scalar's leading byte.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_utf8_char(s: *const u8, offset: usize) -> *mut u8 {
    let suffix = &unsafe { avocet_str_bytes(s) }[offset..];
    let first = suffix[0];
    let width =
        1 + usize::from(first >= 0xC0) + usize::from(first >= 0xE0) + usize::from(first >= 0xF0);
    let bytes = &suffix[..width];
    unsafe { avocet_str_new(bytes.as_ptr(), bytes.len()) }
}

fn chars_list(s: &str) -> *mut u8 {
    new_str_list(s.char_indices().map(|(i, c)| &s[i..i + c.len_utf8()]))
}

/// `s.slice(start, end)`: the bytes `start..end`, clamped to the string and snapped down to
/// character boundaries. `end < start` gives the empty string.
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_slice(s: *const u8, start: i64, end: i64) -> *mut u8 {
    let s = unsafe { as_str(s) };
    let start = floor_boundary(s, start);
    let end = floor_boundary(s, end).max(start);
    new_str(&s[start..end])
}

/// Three-way byte-wise (code point order) comparison: `-1`, `0`, or `1`.
///
/// # Safety
/// Both arguments must be null or valid Avocet strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_cmp(a: *const u8, b: *const u8) -> i64 {
    let (a, b) = unsafe { (avocet_str_bytes(a), avocet_str_bytes(b)) };
    match a.cmp(b) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

/// `1` if `s` is a base-10 `i64` literal (optional sign, no surrounding whitespace).
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_is_int(s: *const u8) -> i64 {
    i64::from(unsafe { as_str(s) }.parse::<i64>().is_ok())
}

/// The value of an `i64` literal accepted by [`avocet_str_is_int`] (`0` otherwise).
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_to_int(s: *const u8) -> i64 {
    unsafe { as_str(s) }.parse::<i64>().unwrap_or(0)
}

/// `1` if `s` is a decimal or scientific `f64` literal (also `inf` / `NaN`).
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_is_float(s: *const u8) -> i64 {
    i64::from(unsafe { as_str(s) }.parse::<f64>().is_ok())
}

/// The value of an `f64` literal accepted by [`avocet_str_is_float`] (`0.0` otherwise).
///
/// # Safety
/// `s` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_to_float(s: *const u8) -> f64 {
    unsafe { as_str(s) }.parse::<f64>().unwrap_or(0.0)
}

fn pad(s: &str, width: i64, fill: &str, left: bool) -> *mut u8 {
    let count = s.chars().count();
    let width = usize::try_from(width).unwrap_or(0);
    if count >= width {
        return new_str(s);
    }
    let padding: String = std::iter::repeat_n(fill_char(fill), width - count).collect();
    if left {
        new_str(&(padding + s))
    } else {
        new_str(&(s.to_string() + &padding))
    }
}

/// `s.pad_left(width, fill)`: prepends the first character of `fill` (space if empty) until
/// `s` is `width` characters long.
///
/// # Safety
/// `s` and `fill` must be null or valid Avocet strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_pad_left(s: *const u8, width: i64, fill: *const u8) -> *mut u8 {
    unsafe { pad(as_str(s), width, as_str(fill), true) }
}

/// `s.pad_right(width, fill)`.
///
/// # Safety
/// `s` and `fill` must be null or valid Avocet strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_pad_right(
    s: *const u8,
    width: i64,
    fill: *const u8,
) -> *mut u8 {
    unsafe { pad(as_str(s), width, as_str(fill), false) }
}

/// `parts.join(sep)` for a `[str]` list.
///
/// # Safety
/// `list` must be null or a valid list of Avocet strings; `sep` null or a valid string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_join(list: *const u8, sep: *const u8) -> *mut u8 {
    let sep = unsafe { as_str(sep) };
    let parts: Vec<&str> = unsafe { list_elems_raw(list) }
        .iter()
        .map(|&p| unsafe { as_str(p as *const u8) })
        .collect();
    new_str(&parts.join(sep))
}

/// `x.to_fixed(digits)`: decimal notation with exactly `digits` fractional digits (0–17).
#[unsafe(no_mangle)]
pub extern "C" fn avocet_f64_to_fixed(x: f64, digits: i64) -> *mut u8 {
    let digits = digits.clamp(0, 17) as usize;
    new_str(&format!("{x:.digits$}"))
}

// ---------------------------------------------------------------------------------------------
// Interpolation format specs: `"{x:>8.2}"`
// ---------------------------------------------------------------------------------------------

/// A parsed `[[fill]align][+][0][width][.precision][type]` spec. The type checker validates the
/// spec (and that it fits the value's type) before any code runs; anything it would reject is
/// treated here as "no formatting".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FormatSpec {
    pub fill: Option<char>,
    /// `<` left, `>` right, `^` center.
    pub align: Option<char>,
    pub plus: bool,
    pub zero: bool,
    pub width: usize,
    pub precision: Option<usize>,
    /// `x`, `X`, `b`, `o` (integers) or `e` (floats).
    pub kind: Option<char>,
}

impl FormatSpec {
    /// Parses a spec, or explains why it is invalid.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let chars: Vec<char> = spec.chars().collect();
        let mut out = Self::default();
        let mut i = 0;
        let is_align = |c: char| matches!(c, '<' | '>' | '^');
        if chars.len() >= 2 && is_align(chars[1]) {
            out.fill = Some(chars[0]);
            out.align = Some(chars[1]);
            i = 2;
        } else if chars.first().copied().is_some_and(is_align) {
            out.align = Some(chars[0]);
            i = 1;
        }
        if chars.get(i) == Some(&'+') {
            out.plus = true;
            i += 1;
        }
        if chars.get(i) == Some(&'0') {
            out.zero = true;
            i += 1;
        }
        let digits = |i: &mut usize| {
            let start = *i;
            while chars.get(*i).is_some_and(char::is_ascii_digit) {
                *i += 1;
            }
            chars[start..*i].iter().collect::<String>()
        };
        let width = digits(&mut i);
        if !width.is_empty() {
            out.width = width
                .parse()
                .map_err(|_| "width is too large".to_string())?;
        }
        if chars.get(i) == Some(&'.') {
            i += 1;
            let precision = digits(&mut i);
            if precision.is_empty() {
                return Err("expected digits after '.'".into());
            }
            out.precision = Some(precision.parse().map_err(|_| "precision is too large")?);
        }
        if let Some(&c) = chars.get(i) {
            if !matches!(c, 'x' | 'X' | 'b' | 'o' | 'e') {
                return Err(format!("unknown format type '{c}'"));
            }
            out.kind = Some(c);
            i += 1;
        }
        if i != chars.len() {
            return Err(format!(
                "unexpected '{}'",
                chars[i..].iter().collect::<String>()
            ));
        }
        if out.width > 4096 || out.precision.is_some_and(|p| p > 64) {
            return Err("width must be at most 4096 and precision at most 64".into());
        }
        Ok(out)
    }

    /// Pads `body` (already carrying its sign) to `width`.
    fn pad(&self, body: String, numeric: bool) -> String {
        let count = body.chars().count();
        if count >= self.width {
            return body;
        }
        let gap = self.width - count;
        if numeric && self.zero && self.align.is_none() {
            let (sign, digits) = match body.strip_prefix(['-', '+']) {
                Some(rest) => (&body[..1], rest),
                None => ("", body.as_str()),
            };
            return format!("{sign}{}{digits}", "0".repeat(gap));
        }
        let fill = self.fill.unwrap_or(' ').to_string();
        match self.align.unwrap_or(if numeric { '>' } else { '<' }) {
            '<' => body + &fill.repeat(gap),
            '^' => format!(
                "{}{body}{}",
                fill.repeat(gap / 2),
                fill.repeat(gap - gap / 2)
            ),
            _ => fill.repeat(gap) + &body,
        }
    }

    fn signed(&self, negative: bool, magnitude: String) -> String {
        if negative {
            format!("-{magnitude}")
        } else if self.plus {
            format!("+{magnitude}")
        } else {
            magnitude
        }
    }
}

unsafe fn spec_of(spec: *const u8) -> FormatSpec {
    FormatSpec::parse(unsafe { as_str(spec) }).unwrap_or_default()
}

fn fmt_unsigned(spec: &FormatSpec, negative: bool, magnitude: u128) -> *mut u8 {
    let digits = match spec.kind {
        Some('x') => format!("{magnitude:x}"),
        Some('X') => format!("{magnitude:X}"),
        Some('b') => format!("{magnitude:b}"),
        Some('o') => format!("{magnitude:o}"),
        _ => magnitude.to_string(),
    };
    new_str(&spec.pad(spec.signed(negative, digits), true))
}

/// `"{n:spec}"` for signed integers.
///
/// # Safety
/// `spec` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_fmt_i64(x: i64, spec: *const u8) -> *mut u8 {
    let spec = unsafe { spec_of(spec) };
    fmt_unsigned(&spec, x < 0, i128::from(x).unsigned_abs())
}

/// `"{n:spec}"` for `u64`.
///
/// # Safety
/// `spec` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_fmt_u64(x: i64, spec: *const u8) -> *mut u8 {
    let spec = unsafe { spec_of(spec) };
    fmt_unsigned(&spec, false, u128::from(x as u64))
}

/// `"{x:spec}"` for floats (`f32` values are widened first).
///
/// # Safety
/// `spec` must be null or a valid Avocet string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_fmt_f64(x: f64, spec: *const u8) -> *mut u8 {
    let spec = unsafe { spec_of(spec) };
    let magnitude = x.abs();
    let digits = match (spec.kind, spec.precision) {
        (Some('e'), Some(p)) => format!("{magnitude:.p$e}"),
        (Some('e'), None) => format!("{magnitude:e}"),
        (_, Some(p)) => format!("{magnitude:.p$}"),
        _ => magnitude.to_string(),
    };
    // `-0.0` prints as `0` like the default display; NaN has no sign.
    let negative = x.is_sign_negative() && x != 0.0 && !x.is_nan();
    new_str(&spec.pad(spec.signed(negative, digits), true))
}

/// `"{s:spec}"` for strings; `.precision` keeps at most that many characters.
///
/// # Safety
/// `s` and `spec` must be null or valid Avocet strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_fmt_str(s: *const u8, spec: *const u8) -> *mut u8 {
    let (s, spec) = unsafe { (as_str(s), spec_of(spec)) };
    let body: String = match spec.precision {
        Some(p) => s.chars().take(p).collect(),
        None => s.to_string(),
    };
    new_str(&spec.pad(body, false))
}

// ---------------------------------------------------------------------------------------------
// Lists
// ---------------------------------------------------------------------------------------------

/// Sorted copy of a scalar list of any stride. `signed` sign-extends narrow elements before
/// comparing them.
fn sorted_by(list: *const u8, signed: bool, cmp: impl FnMut(&i64, &i64) -> Ordering) -> *mut u8 {
    let stride = unsafe { crate::collections::list_stride(list) };
    let mut items = unsafe { crate::collections::list_elem_words(list) };
    if signed && stride < 8 {
        let shift = 64 - 8 * stride as u32;
        for item in &mut items {
            *item = (*item << shift) >> shift;
        }
    }
    items.sort_by(cmp);
    crate::collections::list_from_words(stride, &items)
}

/// Stable ascending copy of a list of signed integers of any width.
///
/// # Safety
/// `list` must be null or a valid Avocet list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_sorted_i64(list: *const u8) -> *mut u8 {
    sorted_by(list, true, i64::cmp)
}

/// Stable ascending copy of a list of `u64` values.
///
/// # Safety
/// `list` must be null or a valid Avocet list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_sorted_u64(list: *const u8) -> *mut u8 {
    sorted_by(list, false, |a, b| (*a as u64).cmp(&(*b as u64)))
}

/// Stable ascending copy of a `[f64]` list in IEEE 754 total order (NaN last).
///
/// # Safety
/// `list` must be null or a valid Avocet list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_sorted_f64(list: *const u8) -> *mut u8 {
    sorted_by(list, false, |a, b| {
        f64::from_bits(*a as u64).total_cmp(&f64::from_bits(*b as u64))
    })
}

/// Stable ascending copy of a `[f32]` list in IEEE 754 total order (NaN last).
///
/// # Safety
/// `list` must be null or a valid Avocet list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_sorted_f32(list: *const u8) -> *mut u8 {
    sorted_by(list, false, |a, b| {
        f32::from_bits(*a as u32).total_cmp(&f32::from_bits(*b as u32))
    })
}

/// Stable ascending copy of a `[str]` list in byte (code point) order.
///
/// # Safety
/// `list` must be null or a valid list of Avocet strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_sorted_str(list: *const u8) -> *mut u8 {
    sorted_by(list, false, |a, b| unsafe {
        avocet_str_bytes(*a as *const u8).cmp(avocet_str_bytes(*b as *const u8))
    })
}

/// `a == b` on lists, element by element. The low four bits select the leaf equality: 0 compares
/// word values, 1 strings by content, 2 `f64`, 3 `f32`, 4 two-word `Id` identities, 16–19
/// Optional scalar payloads, and 32–127 Result scalar payload pairs. Higher bytes encode nested
/// List depth, so kind 258 compares a List of List<f64>.
///
/// # Safety
/// `a` and `b` must be null or valid Avocet lists whose elements match `kind`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_eq(a: *const u8, b: *const u8, kind: i64) -> i64 {
    if kind == 0 {
        let (a, b) = (a.cast::<AvocetList>(), b.cast::<AvocetList>());
        let (a_len, a_stride) = if a.is_null() {
            (0, 8)
        } else {
            let list = unsafe { &*a };
            (list.len, list.stride)
        };
        let (b_len, b_stride) = if b.is_null() {
            (0, 8)
        } else {
            let list = unsafe { &*b };
            (list.len, list.stride)
        };
        if a_len != b_len {
            return 0;
        }
        if a_len == 0 {
            return 1;
        }
        if a_stride != b_stride {
            return 0;
        }
        let equal = (0..a_len).all(|index| {
            if a.is_null() || b.is_null() {
                return false;
            }
            let (a, b) = unsafe { (&*a, &*b) };
            unsafe {
                let x = a.data.cast::<u8>().add(index * a.stride);
                let y = b.data.cast::<u8>().add(index * b.stride);
                std::slice::from_raw_parts(x, a.stride) == std::slice::from_raw_parts(y, b.stride)
            }
        });
        return i64::from(equal);
    }
    let (a_list, b_list) = (a.cast::<AvocetList>(), b.cast::<AvocetList>());
    let (a_len, b_len) = unsafe {
        (
            if a_list.is_null() { 0 } else { (*a_list).len },
            if b_list.is_null() { 0 } else { (*b_list).len },
        )
    };
    if a_len != b_len {
        return 0;
    }
    if a_len == 0 {
        return 1;
    }
    if a_list.is_null() || b_list.is_null() {
        return 0;
    }
    let (a_list, b_list) = unsafe { (&*a_list, &*b_list) };
    if a_list.stride != b_list.stride {
        return 0;
    }
    let depth = kind >> 8;
    let leaf_kind = kind & 255;
    if depth == 0 && leaf_kind == 5 {
        return 1;
    }
    let eq = (0..a_len).all(|index| {
        let a_element = unsafe { a_list.data.cast::<u8>().add(index * a_list.stride) };
        let b_element = unsafe { b_list.data.cast::<u8>().add(index * b_list.stride) };
        if depth > 0 {
            if a_list.stride != 8 {
                return false;
            }
            let nested_kind = ((depth - 1) << 8) | leaf_kind;
            let x = unsafe { read_elem_bits(a_element, 8) };
            let y = unsafe { read_elem_bits(b_element, 8) };
            unsafe { avocet_list_eq(x as *const u8, y as *const u8, nested_kind) != 0 }
        } else if (16..=19).contains(&leaf_kind) {
            let x = unsafe { read_elem_bits(a_element, a_list.stride) } as *const u8;
            let y = unsafe { read_elem_bits(b_element, b_list.stride) } as *const u8;
            let (x_tag, y_tag) = unsafe { (avocet_tagged_tag(x), avocet_tagged_tag(y)) };
            if x_tag != y_tag {
                return false;
            }
            if x_tag < 0 {
                return true;
            }
            if x_tag != 1 {
                return false;
            }
            let (x, y) = unsafe { (avocet_tagged_field(x, 0), avocet_tagged_field(y, 0)) };
            match leaf_kind - 16 {
                1 => unsafe {
                    avocet_str_bytes(x as *const u8) == avocet_str_bytes(y as *const u8)
                },
                2 => f64::from_bits(x as u64) == f64::from_bits(y as u64),
                3 => f32::from_bits(x as u32) == f32::from_bits(y as u32),
                0 => x == y,
                _ => false,
            }
        } else if (32..128).contains(&leaf_kind) {
            let x = unsafe { read_elem_bits(a_element, a_list.stride) } as *const u8;
            let y = unsafe { read_elem_bits(b_element, b_list.stride) } as *const u8;
            let (x_tag, y_tag) = unsafe { (avocet_tagged_tag(x), avocet_tagged_tag(y)) };
            if x_tag != y_tag || !matches!(x_tag, 0 | 1) {
                return false;
            }
            let result_leaf = leaf_kind - 32;
            let payload_kind = if x_tag == 0 {
                result_leaf & 15
            } else {
                result_leaf >> 4
            };
            let (x, y) = unsafe { (avocet_tagged_field(x, 0), avocet_tagged_field(y, 0)) };
            match payload_kind {
                1 => unsafe {
                    avocet_str_bytes(x as *const u8) == avocet_str_bytes(y as *const u8)
                },
                2 => f64::from_bits(x as u64) == f64::from_bits(y as u64),
                3 => f32::from_bits(x as u32) == f32::from_bits(y as u32),
                0 => x == y,
                _ => false,
            }
        } else if leaf_kind == 4 {
            if a_list.stride < 16 {
                return false;
            }
            let (x0, x1, y0, y1) = unsafe {
                (
                    a_element.cast::<u64>().read_unaligned(),
                    a_element.add(8).cast::<u64>().read_unaligned(),
                    b_element.cast::<u64>().read_unaligned(),
                    b_element.add(8).cast::<u64>().read_unaligned(),
                )
            };
            x0 == y0 && x1 == y1
        } else {
            if a_list.stride > 8 {
                return false;
            }
            let x = unsafe { read_elem_bits(a_element, a_list.stride) } as i64;
            let y = unsafe { read_elem_bits(b_element, b_list.stride) } as i64;
            match leaf_kind {
                1 => unsafe {
                    avocet_str_bytes(x as *const u8) == avocet_str_bytes(y as *const u8)
                },
                2 => f64::from_bits(x as u64) == f64::from_bits(y as u64),
                3 => f32::from_bits(x as u32) == f32::from_bits(y as u32),
                0 => x == y,
                _ => false,
            }
        }
    });
    i64::from(eq)
}

/// Reversed copy of `list`.
///
/// # Safety
/// `list` must be null or a valid Avocet list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_reversed(list: *const u8) -> *mut u8 {
    unsafe { copy_strided_list_range(list, 0, avocet_list_len(list).max(0) as usize, true) }
}

/// Copy of the elements `start..end`, clamped to the list; `end < start` gives `[]`.
///
/// # Safety
/// `list` must be null or a valid Avocet list.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_slice(list: *const u8, start: i64, end: i64) -> *mut u8 {
    let len = unsafe { avocet_list_len(list) }.max(0);
    let start = start.clamp(0, len) as usize;
    let end = (end.clamp(0, len) as usize).max(start);
    unsafe { copy_strided_list_range(list, start, end, false) }
}

/// `a + b` / `a.concat(b)`: a new list with the elements of `a` followed by those of `b`.
///
/// # Safety
/// Both arguments must be null or valid Avocet lists.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_concat(a: *const u8, b: *const u8) -> *mut u8 {
    let a_len = unsafe { avocet_list_len(a) }.max(0) as usize;
    let b_len = unsafe { avocet_list_len(b) }.max(0) as usize;
    let stride = unsafe {
        if !a.is_null() {
            (&*a.cast::<AvocetList>()).stride
        } else if !b.is_null() {
            (&*b.cast::<AvocetList>()).stride
        } else {
            8
        }
    };
    if a_len > 0 && b_len > 0 && unsafe { (&*b.cast::<AvocetList>()).stride != stride } {
        return ptr::null_mut();
    }
    let out = avocet_list_new_layout(a_len + b_len, stride);
    unsafe {
        for (list, len) in [(a, a_len), (b, b_len)] {
            if list.is_null() {
                continue;
            }
            let src = &*list.cast::<AvocetList>();
            for index in 0..len {
                avocet_list_push_bytes(out, src.data.cast::<u8>().add(index * src.stride), stride);
            }
        }
    }
    out
}

unsafe fn copy_strided_list_range(
    list: *const u8,
    start: usize,
    end: usize,
    reverse: bool,
) -> *mut u8 {
    let (len, stride) = if list.is_null() {
        (0, 8)
    } else {
        let src = unsafe { &*list.cast::<AvocetList>() };
        (src.len, src.stride)
    };
    let start = start.min(len);
    let end = end.min(len).max(start);
    let count = end - start;
    let out = avocet_list_new_layout(count, stride);
    if list.is_null() {
        return out;
    }
    let src = unsafe { &*list.cast::<AvocetList>() };
    for offset in 0..count {
        let index = if reverse {
            end - offset - 1
        } else {
            start + offset
        };
        let item = unsafe { src.data.cast::<u8>().add(index * stride) };
        unsafe { avocet_list_push_bytes(out, item, stride) };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collections::{avocet_list_get_bytes, avocet_list_len};

    fn s(text: &str) -> *mut u8 {
        new_str(text)
    }

    fn text(p: *const u8) -> String {
        unsafe { as_str(p) }.to_string()
    }

    fn strs(list: *const u8) -> Vec<String> {
        unsafe { list_elems_raw(list) }
            .iter()
            .map(|&p| text(p as *const u8))
            .collect()
    }

    #[test]
    fn string_primitives() {
        // Reclaims the strings and lists the assertions leave behind (LSAN in CI).
        let _heap = crate::alloc::JitAllocScope::enter();
        unsafe {
            assert_eq!(text(avocet_str_trim(s("  hi \n"))), "hi");
            assert_eq!(text(avocet_str_to_upper(s("straße"))), "STRASSE");
            assert_eq!(avocet_str_find(s("hello"), s("ll")), 2);
            assert_eq!(avocet_str_find(s("hello"), s("z")), -1);
            assert_eq!(
                text(avocet_str_replace(s("a-b-c"), s("-"), s("+"))),
                "a+b+c"
            );
            assert_eq!(text(avocet_str_replace(s("abc"), s(""), s("x"))), "abc");
            assert_eq!(text(avocet_str_repeat(s("ab"), 3)), "ababab");
            assert_eq!(text(avocet_str_repeat(s("ab"), -1)), "");
            assert_eq!(
                strs(avocet_str_split(s("a,b,,c"), s(","))),
                ["a", "b", "", "c"]
            );
            assert_eq!(strs(avocet_str_split(s("añb"), s(""))), ["a", "ñ", "b"]);
            assert_eq!(strs(avocet_str_lines(s("x\r\ny\n"))), ["x", "y"]);
            // "ñ" is two bytes: a slice ending inside it snaps back to the boundary.
            assert_eq!(text(avocet_str_slice(s("añb"), 0, 2)), "a");
            assert_eq!(text(avocet_str_slice(s("abc"), 2, 99)), "c");
            assert_eq!(text(avocet_str_slice(s("abc"), 2, 1)), "");
            assert_eq!(avocet_str_cmp(s("apple"), s("banana")), -1);
            assert_eq!(avocet_str_cmp(s("b"), s("b")), 0);
            assert_eq!(avocet_str_is_int(s("-42")), 1);
            assert_eq!(avocet_str_to_int(s("-42")), -42);
            assert_eq!(avocet_str_is_int(s(" 4")), 0);
            assert_eq!(avocet_str_is_float(s("2.5e3")), 1);
            assert_eq!(avocet_str_to_float(s("2.5e3")), 2500.0);
            assert_eq!(text(avocet_str_pad_left(s("7"), 3, s("0"))), "007");
            assert_eq!(text(avocet_str_pad_right(s("ab"), 4, s(""))), "ab  ");
            assert_eq!(text(avocet_str_pad_left(s("long"), 2, s("*"))), "long");
            let parts = avocet_str_split(s("x y z"), s(" "));
            assert_eq!(text(avocet_str_join(parts, s("-"))), "x-y-z");
            assert_eq!(avocet_str_ends_with(s("file.avo"), s(".avo")), 1);
        }
        assert_eq!(text(avocet_f64_to_fixed(1.23456, 2)), "1.23");
        assert_eq!(text(avocet_f64_to_fixed(2.5, 0)), "2");
    }

    #[test]
    fn list_primitives() {
        // Reclaims the strings and lists the assertions leave behind (LSAN in CI).
        let _heap = crate::alloc::JitAllocScope::enter();
        let ints = new_list(&[3, -1, 2]);
        unsafe {
            assert_eq!(list_elems_raw(avocet_list_sorted_i64(ints)), [-1, 2, 3]);
            assert_eq!(list_elems_raw(avocet_list_reversed(ints)), [2, -1, 3]);
            assert_eq!(list_elems_raw(avocet_list_slice(ints, 1, 99)), [-1, 2]);
            assert_eq!(avocet_list_len(avocet_list_slice(ints, 2, 1)), 0);
            assert_eq!(list_elems_raw(avocet_list_concat(ints, ints)).len(), 6);
            let floats = new_list(&[2.5f64.to_bits() as i64, (-1.0f64).to_bits() as i64]);
            let sorted: Vec<f64> = list_elems_raw(avocet_list_sorted_f64(floats))
                .iter()
                .map(|&b| f64::from_bits(b as u64))
                .collect();
            assert_eq!(sorted, [-1.0, 2.5]);
            let words = avocet_str_split(s("pear apple fig"), s(" "));
            assert_eq!(
                strs(avocet_list_sorted_str(words)),
                ["apple", "fig", "pear"]
            );
            // The input list is left untouched.
            assert_eq!(strs(words), ["pear", "apple", "fig"]);
        }
    }

    #[test]
    fn generic_list_copies_preserve_wide_elements() {
        let _heap = crate::alloc::JitAllocScope::enter();
        unsafe {
            let list = avocet_list_new_layout(2, 16);
            let a = [11_u64, 101];
            let b = [22_u64, 202];
            avocet_list_push_bytes(list, a.as_ptr().cast(), 16);
            avocet_list_push_bytes(list, b.as_ptr().cast(), 16);

            let reversed = avocet_list_reversed(list);
            let sliced = avocet_list_slice(list, 1, 2);
            let joined = avocet_list_concat(list, reversed);
            assert_eq!(avocet_list_len(reversed), 2);
            assert_eq!(avocet_list_len(sliced), 1);
            assert_eq!(avocet_list_len(joined), 4);
            assert_eq!(avocet_list_eq(list, sliced, 0), 0);
            assert_eq!(avocet_list_eq(list, avocet_list_copy(list), 0), 1);

            let mut actual = [0_u64; 2];
            avocet_list_get_bytes(reversed, 0, actual.as_mut_ptr().cast(), 16);
            assert_eq!(actual, b);
            avocet_list_get_bytes(sliced, 0, actual.as_mut_ptr().cast(), 16);
            assert_eq!(actual, b);
        }
    }

    #[test]
    fn nested_list_equality_uses_leaf_ieee_equality() {
        let _heap = crate::alloc::JitAllocScope::enter();
        unsafe {
            let inner_a = new_list(&[1.0f64.to_bits() as i64, (-0.0f64).to_bits() as i64]);
            let inner_b = new_list(&[1.0f64.to_bits() as i64, 0.0f64.to_bits() as i64]);
            let inner_short = new_list(&[1.0f64.to_bits() as i64]);
            let outer_a = new_list(&[inner_a as i64]);
            let outer_b = new_list(&[inner_b as i64]);
            let outer_short = new_list(&[inner_short as i64]);

            assert_eq!(avocet_list_eq(outer_a, outer_b, 258), 1);
            assert_eq!(avocet_list_eq(outer_a, outer_short, 258), 0);

            let nan = f64::NAN.to_bits() as i64;
            let inner_nan_a = new_list(&[nan]);
            let inner_nan_b = new_list(&[nan]);
            let outer_nan_a = new_list(&[inner_nan_a as i64]);
            let outer_nan_b = new_list(&[inner_nan_b as i64]);
            assert_eq!(avocet_list_eq(outer_nan_a, outer_nan_b, 258), 0);

            let inner_str_a = new_list(&[s("left") as i64, s("right") as i64]);
            let inner_str_b = new_list(&[s("left") as i64, s("right") as i64]);
            let inner_str_different = new_list(&[s("left") as i64, s("other") as i64]);
            let outer_str_a = new_list(&[inner_str_a as i64]);
            let outer_str_b = new_list(&[inner_str_b as i64]);
            let outer_str_different = new_list(&[inner_str_different as i64]);
            assert_eq!(avocet_list_eq(outer_str_a, outer_str_b, 257), 1);
            assert_eq!(avocet_list_eq(outer_str_a, outer_str_different, 257), 0);

            let make_ids = |values: [[u64; 2]; 2]| {
                let list = avocet_list_new_layout(values.len(), 16);
                for value in values {
                    avocet_list_push_bytes(list, value.as_ptr().cast(), 16);
                }
                list
            };
            let ids_a = make_ids([[11, (4 << 32) | 2], [11, (4 << 32) | 3]]);
            let ids_b = make_ids([[11, (4 << 32) | 2], [11, (4 << 32) | 3]]);
            let ids_different = make_ids([[11, (4 << 32) | 2], [11, (5 << 32) | 3]]);
            assert_eq!(avocet_list_eq(ids_a, ids_b, 4), 1);
            assert_eq!(avocet_list_eq(ids_a, ids_different, 4), 0);

            let nested_ids_a = new_list(&[ids_a as i64]);
            let nested_ids_b = new_list(&[ids_b as i64]);
            let nested_ids_different = new_list(&[ids_different as i64]);
            assert_eq!(avocet_list_eq(nested_ids_a, nested_ids_b, 260), 1);
            assert_eq!(avocet_list_eq(nested_ids_a, nested_ids_different, 260), 0);

            let some_zero_a = crate::collections::avocet_tagged_new1(1, (-0.0f64).to_bits() as i64);
            let some_zero_b = crate::collections::avocet_tagged_new1(1, 0.0f64.to_bits() as i64);
            let some_nan_a = crate::collections::avocet_tagged_new1(1, f64::NAN.to_bits() as i64);
            let some_nan_b = crate::collections::avocet_tagged_new1(1, f64::NAN.to_bits() as i64);
            let optional_a = new_list(&[some_zero_a as i64, 0]);
            let optional_b = new_list(&[some_zero_b as i64, 0]);
            let optional_nan_a = new_list(&[some_nan_a as i64]);
            let optional_nan_b = new_list(&[some_nan_b as i64]);
            assert_eq!(avocet_list_eq(optional_a, optional_b, 18), 1);
            assert_eq!(avocet_list_eq(optional_nan_a, optional_nan_b, 18), 0);

            let ok_a = crate::collections::avocet_tagged_new1(0, (-0.0f64).to_bits() as i64);
            let ok_b = crate::collections::avocet_tagged_new1(0, 0.0f64.to_bits() as i64);
            let err_a = crate::collections::avocet_tagged_new1(1, s("bad") as i64);
            let err_b = crate::collections::avocet_tagged_new1(1, s("bad") as i64);
            let err_different = crate::collections::avocet_tagged_new1(1, s("other") as i64);
            let ok_list_a = new_list(&[ok_a as i64]);
            let ok_list_b = new_list(&[ok_b as i64]);
            let err_list_a = new_list(&[err_a as i64]);
            let err_list_b = new_list(&[err_b as i64]);
            let err_list_different = new_list(&[err_different as i64]);
            assert_eq!(avocet_list_eq(ok_list_a, ok_list_b, 50), 1);
            assert_eq!(avocet_list_eq(err_list_a, err_list_b, 50), 1);
            assert_eq!(avocet_list_eq(ok_list_a, err_list_a, 50), 0);
            assert_eq!(avocet_list_eq(err_list_a, err_list_different, 50), 0);

            let empty_tuple_a = avocet_list_new_layout(2, 1);
            let empty_tuple_b = avocet_list_new_layout(2, 1);
            avocet_list_push_bytes(empty_tuple_a, [0_u8].as_ptr(), 1);
            avocet_list_push_bytes(empty_tuple_a, [1_u8].as_ptr(), 1);
            avocet_list_push_bytes(empty_tuple_b, [9_u8].as_ptr(), 1);
            avocet_list_push_bytes(empty_tuple_b, [8_u8].as_ptr(), 1);
            assert_eq!(avocet_list_eq(empty_tuple_a, empty_tuple_b, 5), 1);
        }
    }

    #[test]
    fn format_specs() {
        // Reclaims the strings and lists the assertions leave behind (LSAN in CI).
        let _heap = crate::alloc::JitAllocScope::enter();
        let f = |x: f64, spec: &str| text(unsafe { avocet_fmt_f64(x, s(spec)) });
        let i = |x: i64, spec: &str| text(unsafe { avocet_fmt_i64(x, s(spec)) });
        let st = |x: &str, spec: &str| text(unsafe { avocet_fmt_str(s(x), s(spec)) });
        assert_eq!(f(1.23456, ".2"), "1.23");
        assert_eq!(f(1.23456, "8.3"), "   1.235");
        assert_eq!(f(-2.5, "08.2"), "-0002.50");
        assert_eq!(f(2.5, "+.1"), "+2.5");
        assert_eq!(f(1234.5, ".2e"), "1.23e3");
        assert_eq!(f(-0.0, ""), "0");
        assert_eq!(i(42, "05"), "00042");
        assert_eq!(i(-42, "05"), "-0042");
        assert_eq!(i(255, "x"), "ff");
        assert_eq!(i(255, "#>6X"), "####FF");
        assert_eq!(i(5, "b"), "101");
        assert_eq!(i(-8, "o"), "-10");
        assert_eq!(i(7, "^5"), "  7  ");
        assert_eq!(i(i64::MIN, ""), "-9223372036854775808");
        assert_eq!(
            text(unsafe { avocet_fmt_u64(-1, s("")) }),
            "18446744073709551615"
        );
        assert_eq!(st("ab", ">4"), "  ab");
        assert_eq!(st("ab", "4"), "ab  ");
        assert_eq!(st("abcdef", ".3"), "abc");
        assert_eq!(st("é", "*^4"), "*é**");
        assert!(FormatSpec::parse("..2").is_err());
        assert!(FormatSpec::parse("q").is_err());
        assert!(FormatSpec::parse(".").is_err());
        assert_eq!(FormatSpec::parse("").unwrap(), FormatSpec::default());
    }

    #[test]
    fn every_core_fn_is_unique_and_resolvable() {
        for (i, f) in CORE_FNS.iter().enumerate() {
            assert_eq!(core_fn_index(f.name), Some(i), "{}", f.name);
            assert!(!f.addr.is_null());
        }
    }

    #[test]
    fn generic_map_v1_runtime_signatures_match_the_stable_abi() {
        let signature = |name| {
            let index = core_fn_index(name).unwrap_or_else(|| panic!("missing {name}"));
            let function = &CORE_FNS[index];
            (function.params, function.ret)
        };
        assert_eq!(
            signature("avocet_map_new_v1"),
            (&[I32, I64, I64][..], Some(I32))
        );
        assert_eq!(
            signature("avocet_map_insert_owned_v1"),
            (&[I64, I64, I64][..], Some(I32))
        );
        assert_eq!(
            signature("avocet_map_get_owned_v1"),
            (&[I64, I64, I64, I64][..], Some(I32))
        );
        assert_eq!(
            signature("avocet_map_contains_v1"),
            (&[I64, I64][..], Some(I64))
        );
        assert_eq!(
            signature("avocet_map_remove_owned_v1"),
            (&[I64, I64, I64, I64][..], Some(I32))
        );
        assert_eq!(
            signature("avocet_map_keys_v1"),
            (&[I64, I64][..], Some(I64))
        );
        assert_eq!(
            signature("avocet_map_copy_v1"),
            (&[I64, I64][..], Some(I32))
        );
        assert_eq!(
            signature("avocet_map_cow_owned_v1"),
            (&[I64, I64][..], Some(I32))
        );
        assert_eq!(signature("avocet_map_len"), (&[I64][..], Some(I64)));
        assert_eq!(
            signature("avocet_map_iter_state_size_v1"),
            (&[][..], Some(I64))
        );
        assert_eq!(
            signature("avocet_map_iter_begin_v1"),
            (&[I64, I64][..], Some(I32))
        );
        assert_eq!(
            signature("avocet_map_iter_next_v1"),
            (&[I64, I64, I64, I64, I64, I64][..], Some(I32))
        );
        assert_eq!(signature("avocet_map_iter_end_v1"), (&[I64][..], None));
        assert_eq!(
            signature("avocet_map_lookup_borrowed_v1"),
            (&[I64, I64, I64, I64, I64, I64][..], Some(I32))
        );
        assert_eq!(signature("avocet_map_drop_v1"), (&[I64][..], None));
        for removed in [
            "avocet_map_new",
            "avocet_map_copy",
            "avocet_map_insert",
            "avocet_map_get",
            "avocet_map_drop",
            "avocet_cow_map",
            "avocet_value_descriptor_v1_for_legacy_kind",
            "avocet_value_descriptor_v1_for_optional_str",
            "avocet_value_descriptor_v1_for_id",
        ] {
            assert!(
                core_fn_index(removed).is_none(),
                "legacy Map symbol {removed} should be removed from CORE_FNS"
            );
        }
    }

    #[test]
    fn arena_v1_runtime_signatures_match_the_stable_abi() {
        let signature = |name| {
            let index = core_fn_index(name).unwrap_or_else(|| panic!("missing {name}"));
            (CORE_FNS[index].params, CORE_FNS[index].ret)
        };
        for (name, params) in [
            ("avocet_arena_new_v1", 3),
            ("avocet_arena_insert_owned_v1", 3),
            ("avocet_arena_get_owned_v1", 4),
            ("avocet_arena_replace_owned_v1", 4),
            ("avocet_arena_set_word_v1", 4),
            ("avocet_arena_remove_owned_v1", 4),
            ("avocet_arena_copy_v1", 2),
            ("avocet_arena_cow_owned_v1", 2),
        ] {
            assert_eq!(
                signature(name),
                (&[I64, I64, I64, I64][..params], Some(I32)),
                "{name}"
            );
        }
        for removed in [
            "avocet_arena_new",
            "avocet_arena_new_owned",
            "avocet_arena_new_sized",
            "avocet_arena_owns",
            "avocet_arena_insert",
            "avocet_arena_get",
            "avocet_arena_set",
            "avocet_arena_replace",
            "avocet_arena_remove",
            "avocet_arena_clone",
            "avocet_cow_pool",
        ] {
            assert!(
                core_fn_index(removed).is_none(),
                "one-word Pool symbol {removed} should be removed from CORE_FNS"
            );
        }
    }

    #[test]
    fn http_respond_with_content_type_registration() {
        let index = core_fn_index("avocet_http_respond_with_content_type");

        #[cfg(not(target_family = "wasm"))]
        {
            let f = &CORE_FNS[index.expect("missing HTTP content-type runtime entry")];
            assert_eq!(f.params, &[I64, I64, I64, I64]);
            assert_eq!(f.ret, Some(I64));
            assert!(!f.addr.is_null());
        }

        #[cfg(target_family = "wasm")]
        assert!(index.is_none());
    }
}
