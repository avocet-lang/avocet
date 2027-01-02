//! Standalone AOT executable runtime entry points for `avocet-rt` (Week 23).
//!
//! Linked statically into native binaries produced by `avocet build` / `avocet run`
//! (Cranelift `cranelift-object` `.o`/`.obj` + `avocet-rt`).

use std::cell::Cell;
use std::hint::black_box;
use std::process;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};

use crate::alloc::{
    avocet_alloc, avocet_alloc_at, avocet_drop, avocet_drop_reuse, avocet_drop_reuse_sized,
    avocet_dup, avocet_free, avocet_pin, avocet_promote_atomic, avocet_unpin,
};
use crate::collections::{
    avocet_c_strlen, avocet_list_drop, avocet_list_drop_boxed, avocet_list_drop_lists,
    avocet_list_drop_str, avocet_list_dup_elems, avocet_list_get, avocet_list_len, avocet_list_new,
    avocet_list_push, avocet_list_replace, avocet_list_set, avocet_par_alloc_list,
    avocet_str_append_owned, avocet_str_as_c_str, avocet_str_bytes, avocet_str_concat,
    avocet_str_contains, avocet_str_drop, avocet_str_eq, avocet_str_from_bool, avocet_str_from_c,
    avocet_str_from_f64, avocet_str_from_i64, avocet_str_len, avocet_str_new,
    avocet_str_starts_with, avocet_tagged_alloc, avocet_tagged_drop, avocet_tagged_field,
    avocet_tagged_new1, avocet_tagged_tag,
};
use crate::deferred::{
    avocet_deferred_pending, avocet_drain_deferred, avocet_drain_deferred_all,
    avocet_drop_deferred, avocet_drop_deferred_budget, avocet_enqueue_deferred_child,
};
use crate::pin::{
    avocet_pin_enter, avocet_pin_exit, avocet_pin_guard_acquire, avocet_pin_guard_release,
};
use crate::python::{
    avocet_py_arg, avocet_py_as_buffer, avocet_py_as_writable_buffer, avocet_py_available,
    avocet_py_call, avocet_py_convert, avocet_py_dlpack_to_list, avocet_py_err_message,
    avocet_py_err_type, avocet_py_free_threaded, avocet_py_from_dlpack, avocet_py_getattr,
    avocet_py_len, avocet_py_to_dlpack, avocet_py_version,
};
use crate::simd::{
    avocet_par_dot_f64, avocet_par_map_affine_f64, avocet_par_reduce_sum_f32,
    avocet_par_reduce_sum_f64, avocet_par_reduce_sum_i64, avocet_par_scale_add_f32,
    avocet_par_scale_add_f64, avocet_par_zip_binop_f64, avocet_rt_target_arch,
};
use crate::task::{
    avocet_task_is_cancelled, avocet_task_scope_cancel, avocet_task_scope_enter,
    avocet_task_scope_exit, avocet_task_sleep_ms,
};

thread_local! {
    static LAST_CALL_SITE: Cell<i64> = const { Cell::new(0) };
    static LAST_SHIFT_CONTEXT: Cell<Option<(i64, i64, i64, i64)>> = const { Cell::new(None) };
    static LAST_CLAMP_CONTEXT: Cell<Option<(i64, i64, i64)>> = const { Cell::new(None) };
    static LAST_POOL_EXHAUSTION_CONTEXT: Cell<Option<(i64, i64)>> = const { Cell::new(None) };
}

/// Records the active call-site ID before a function call in AOT binaries.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_aot_set_call_site(call_site: i64) {
    LAST_CALL_SITE.with(|c| c.set(call_site));
}

/// Records the shift count and left operand type before an `E3024` trap.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_record_shift_context(
    count: i64,
    value_type_code: i64,
    count_type_code: i64,
    width: i64,
) {
    LAST_SHIFT_CONTEXT
        .with(|context| context.set(Some((count, value_type_code, count_type_code, width))));
}

/// Takes the dynamic operands recorded immediately before an invalid shift trap.
pub fn take_shift_context() -> Option<(i64, i64, i64, i64)> {
    LAST_SHIFT_CONTEXT.with(Cell::take)
}

/// Records the two clamp bounds and their numeric type before an `E3025` trap.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_record_clamp_context(lo: i64, hi: i64, type_code: i64) {
    LAST_CLAMP_CONTEXT.with(|context| context.set(Some((lo, hi, type_code))));
}

/// Takes the bound values recorded immediately before an invalid clamp trap.
pub fn take_clamp_context() -> Option<(i64, i64, i64)> {
    LAST_CLAMP_CONTEXT.with(Cell::take)
}

/// Records the RFC-0023 exhaustion kind (`1` = `pool_slot_identity_exhausted`,
/// `2` = `pool_identity_exhausted`) and operation (`1` = `Pool.insert`, `2` = `Pool.new`,
/// `3` = `Pool.with_capacity`) immediately before an `E3026` trap.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_record_pool_exhaustion_context(kind_code: i64, op_code: i64) {
    LAST_POOL_EXHAUSTION_CONTEXT.with(|context| context.set(Some((kind_code, op_code))));
}

/// Takes the exhaustion kind and operation recorded before an `E3026` trap.
pub fn take_pool_exhaustion_context() -> Option<(i64, i64)> {
    LAST_POOL_EXHAUSTION_CONTEXT.with(Cell::take)
}

/// A source-level check identified in the high bits of an AOT trap operand.
#[repr(u32)]
pub enum AotTrapKind {
    Precondition = 3012,
    Postcondition = 3013,
    Invariant = 3014,
    DivisionByZero = 3020,
    IntegerOverflow = 3021,
    InvalidShiftCount = 3024,
    InvalidClampBounds = 3025,
    PoolIdentityExhausted = 3026,
    CallbackReleased = 3022,
    MapKeyNotFound = 3099,
}

impl AotTrapKind {
    pub const fn with_id(self, id: u32) -> i64 {
        ((self as i64) << 32) | id as i64
    }
}

/// A failed list read must not return a fabricated element.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_trap_list_bounds(index: i64, len: i64, line: u32, col: u32) -> ! {
    let site = TrapSite { line, col };
    eprintln!("E3023 index_out_of_bounds{site} (index={index}, len={len})");
    process::exit(101);
}

/// Reports a failed runtime check and terminates the AOT process.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_aot_trap(trap: i64) {
    report_trap(trap, TrapSite::default())
}

/// [`avocet_aot_trap`] for a numeric check (`E3020`, `E3021`, `E3024`, `E3025`) at a known place.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_aot_trap_at(code: u32, line: u32, col: u32) -> ! {
    report_trap(i64::from(code) << 32, TrapSite { line, col })
}

/// [`avocet_aot_trap`] for a numeric check whose place is the entry of `sites` that the number
/// in the low bits of `trap` selects. The code of a function then holds no line numbers.
///
/// # Safety
/// `sites` must point to an array with an entry for every trap number of the function.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_aot_trap_in(trap: i64, sites: *const TrapSite) {
    report_trap(trap, unsafe { *sites.add(trap as u32 as usize) })
}

/// Where a trap is in the source: 1-based, and `0:0` when it is not known.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct TrapSite {
    pub line: u32,
    pub col: u32,
}

/// One read-only entry in the program's AOT call-site table (RFC-0026).
///
/// Entries are sorted by `id` ascending and registered once at process startup via
/// [`avocet_aot_set_call_site_table`]. The runtime consults this table only on a trap.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct CallSiteEntry {
    pub id: u32,
    pub line: u32,
    pub col: u32,
    pub file_len: u32,
    pub file_ptr: *const u8,
}

static CALL_SITE_TABLE: AtomicPtr<CallSiteEntry> = AtomicPtr::new(std::ptr::null_mut());
static CALL_SITE_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Registers the program's read-only call-site table once at startup.
///
/// # Safety
/// `entries` must be null (when `count == 0`) or point to `count` static [`CallSiteEntry`]
/// items sorted by `id` that remain valid for the lifetime of the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_aot_set_call_site_table(
    entries: *const CallSiteEntry,
    count: usize,
) {
    CALL_SITE_TABLE.store(entries as *mut CallSiteEntry, Ordering::Release);
    CALL_SITE_COUNT.store(count, Ordering::Release);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SourceLocation<'a> {
    file: &'a str,
    line: u32,
    col: u32,
}

impl std::fmt::Display for SourceLocation<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line == 0 {
            return Ok(());
        }
        if self.file.is_empty() {
            write!(f, "{}:{}", self.line, self.col)
        } else {
            write!(f, "{}:{}:{}", self.file, self.line, self.col)
        }
    }
}

fn lookup_call_site(call_site: u32) -> Option<SourceLocation<'static>> {
    if call_site == 0 {
        return None;
    }
    let ptr = CALL_SITE_TABLE.load(Ordering::Acquire);
    let count = CALL_SITE_COUNT.load(Ordering::Acquire);
    if ptr.is_null() || count == 0 {
        return None;
    }
    // SAFETY: registered by `avocet_aot_set_call_site_table` from static `.rodata`.
    let entries = unsafe { std::slice::from_raw_parts(ptr, count) };
    let idx = entries
        .binary_search_by_key(&call_site, |entry| entry.id)
        .ok()?;
    let entry = &entries[idx];
    if entry.line == 0 {
        return None;
    }
    let file = if entry.file_ptr.is_null() || entry.file_len == 0 {
        ""
    } else {
        // SAFETY: `file_ptr` points to `file_len` UTF-8 bytes in static `.rodata`.
        let bytes = unsafe { std::slice::from_raw_parts(entry.file_ptr, entry.file_len as usize) };
        std::str::from_utf8(bytes).unwrap_or("")
    };
    Some(SourceLocation {
        file,
        line: entry.line,
        col: entry.col,
    })
}

fn raw_file_str<'a>(file_ptr: *const u8, file_len: usize) -> &'a str {
    if file_ptr.is_null() || file_len == 0 {
        return "";
    }
    // SAFETY: caller passes a valid static UTF-8 slice in `.rodata`.
    let bytes = unsafe { std::slice::from_raw_parts(file_ptr, file_len) };
    std::str::from_utf8(bytes).unwrap_or("")
}

fn format_trap_with_call_site(
    trap: i64,
    std_site: Option<SourceLocation<'_>>,
    caller: Option<SourceLocation<'_>>,
) -> String {
    let code = (trap >> 32) as u32;
    if code == AotTrapKind::Precondition as u32 {
        return match (caller, std_site) {
            (Some(c), Some(s)) => format!(
                "avocet runtime error: E3012: contract precondition failed at {c} (precondition defined at {s})"
            ),
            (Some(c), None) => {
                format!("avocet runtime error: E3012: contract precondition failed at {c}")
            }
            (None, Some(s)) => {
                format!("avocet runtime error: E3012: contract precondition failed at {s}")
            }
            (None, None) => "avocet runtime error: E3012: contract precondition failed".to_string(),
        };
    }

    let primary = std_site.map(|s| format!(" at {s}")).unwrap_or_default();
    let secondary = caller
        .map(|c| format!(" (called from {c})"))
        .unwrap_or_default();

    match code {
        c if c == AotTrapKind::InvalidShiftCount as u32 => {
            let context = take_shift_context();
            let (raw_count, ty_code, count_ty_code, width) = context.unwrap_or((0, 0, 0, 64));
            let count = match count_ty_code {
                5 => (raw_count as u8).to_string(),
                6 => (raw_count as u16).to_string(),
                7 => (raw_count as u32).to_string(),
                8 => (raw_count as u64).to_string(),
                _ => raw_count.to_string(),
            };
            let ty = int_type_name(ty_code);
            let count_ty = int_type_name(count_ty_code);
            format!(
                "avocet runtime error: E3024 invalid_shift_count{primary}: {count} ({count_ty}) for {ty} ({width}-bit operand){secondary}"
            )
        }
        c if c == AotTrapKind::InvalidClampBounds as u32 => {
            let (lo, hi, type_code) = take_clamp_context().unwrap_or((0, 0, 0));
            let (lo, hi) = format_clamp_bounds(lo, hi, type_code);
            let ty = clamp_type_name(type_code);
            format!(
                "avocet runtime error: E3025 invalid_clamp_bounds{primary}: lo={lo}, hi={hi} ({ty}); expected non-NaN lo <= hi{secondary}"
            )
        }
        c if c == AotTrapKind::PoolIdentityExhausted as u32 => {
            let (kind_code, op_code) = take_pool_exhaustion_context().unwrap_or((0, 0));
            let kind = match kind_code {
                1 => "pool_slot_identity_exhausted",
                _ => "pool_identity_exhausted",
            };
            let op = match op_code {
                1 => "Pool.insert",
                2 => "Pool.new",
                3 => "Pool.with_capacity",
                _ => "Pool",
            };
            format!("avocet runtime error: E3026 {kind}: {op}{primary}{secondary}")
        }
        _ => {
            let cause = match code {
                c if c == AotTrapKind::Postcondition as u32 => {
                    "E3013: contract postcondition failed"
                }
                c if c == AotTrapKind::Invariant as u32 => "E3014: struct invariant failed",
                c if c == AotTrapKind::DivisionByZero as u32 => "E3020: integer division by zero",
                c if c == AotTrapKind::IntegerOverflow as u32 => "E3021: integer overflow",
                c if c == AotTrapKind::CallbackReleased as u32 => {
                    "E3022: C called a callback after its release"
                }
                c if c == AotTrapKind::MapKeyNotFound as u32 => "E3099: map key not found",
                _ => "contract or assertion failed",
            };
            format!("avocet runtime error: {cause}{primary}{secondary}")
        }
    }
}

fn format_list_bounds_with_call_site(
    index: i64,
    len: i64,
    std_site: Option<SourceLocation<'_>>,
    caller: Option<SourceLocation<'_>>,
) -> String {
    let primary = std_site.map(|s| format!(" at {s}")).unwrap_or_default();
    let secondary = caller
        .map(|c| format!(" (called from {c})"))
        .unwrap_or_default();
    format!("E3023 index_out_of_bounds{primary} (index={index}, len={len}){secondary}")
}

fn int_type_name(code: i64) -> &'static str {
    match code {
        1 => "i8",
        2 => "i16",
        3 => "i32",
        4 => "i64",
        5 => "u8",
        6 => "u16",
        7 => "u32",
        8 => "u64",
        _ => "integer",
    }
}

fn clamp_type_name(code: i64) -> &'static str {
    match code {
        1..=8 => int_type_name(code),
        9 => "f32",
        10 => "f64",
        _ => "number",
    }
}

/// Reports a failed check inside a `$call_site`-bearing `std` body function, consulting the
/// program's read-only call-site table only on the trap path.
///
/// # Safety
/// `sites` must be null or point to an array with an entry for `trap as u32`.
/// `file_ptr` must be null or point to `file_len` valid UTF-8 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_aot_trap_with_call_site(
    trap: i64,
    sites: *const TrapSite,
    file_ptr: *const u8,
    file_len: usize,
    call_site: u32,
) -> ! {
    let site = if sites.is_null() {
        TrapSite::default()
    } else {
        unsafe { *sites.add(trap as u32 as usize) }
    };
    let file = raw_file_str(file_ptr, file_len);
    let std_site = (site.line != 0).then_some(SourceLocation {
        file,
        line: site.line,
        col: site.col,
    });
    let caller = lookup_call_site(call_site);
    eprintln!("{}", format_trap_with_call_site(trap, std_site, caller));
    process::exit(101);
}

/// Reports an out-of-bounds list index inside a `$call_site`-bearing `std` body function.
///
/// # Safety
/// `file_ptr` must be null or point to `file_len` valid UTF-8 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_trap_list_bounds_with_call_site(
    index: i64,
    len: i64,
    line: u32,
    col: u32,
    file_ptr: *const u8,
    file_len: usize,
    call_site: u32,
) -> ! {
    let file = raw_file_str(file_ptr, file_len);
    let std_site = (line != 0).then_some(SourceLocation { file, line, col });
    let caller = lookup_call_site(call_site);
    eprintln!(
        "{}",
        format_list_bounds_with_call_site(index, len, std_site, caller)
    );
    process::exit(101);
}

impl std::fmt::Display for TrapSite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line == 0 {
            return Ok(());
        }
        write!(f, " at {}:{}", self.line, self.col)
    }
}

fn report_trap(trap: i64, site: TrapSite) -> ! {
    let cs = LAST_CALL_SITE.with(Cell::get);
    let trap_id = trap as u32;
    let cause = match (trap >> 32) as u32 {
        code if code == AotTrapKind::Precondition as u32 => "E3012: contract precondition failed",
        code if code == AotTrapKind::Postcondition as u32 => "E3013: contract postcondition failed",
        code if code == AotTrapKind::Invariant as u32 => "E3014: struct invariant failed",
        code if code == AotTrapKind::DivisionByZero as u32 => "E3020: integer division by zero",
        code if code == AotTrapKind::IntegerOverflow as u32 => "E3021: integer overflow",
        code if code == AotTrapKind::InvalidShiftCount as u32 => {
            let context = take_shift_context();
            let (raw_count, ty_code, count_ty_code, width) = context.unwrap_or((0, 0, 0, 64));
            let count = match count_ty_code {
                5 => (raw_count as u8).to_string(),
                6 => (raw_count as u16).to_string(),
                7 => (raw_count as u32).to_string(),
                8 => (raw_count as u64).to_string(),
                _ => raw_count.to_string(),
            };
            let ty = match ty_code {
                1 => "i8",
                2 => "i16",
                3 => "i32",
                4 => "i64",
                5 => "u8",
                6 => "u16",
                7 => "u32",
                8 => "u64",
                _ => "integer",
            };
            let count_ty = match count_ty_code {
                1 => "i8",
                2 => "i16",
                3 => "i32",
                4 => "i64",
                5 => "u8",
                6 => "u16",
                7 => "u32",
                8 => "u64",
                _ => "integer",
            };
            eprintln!(
                "avocet runtime error: E3024 invalid_shift_count{site}: {count} ({count_ty}) for {ty} ({width}-bit operand) (trap_id={trap_id}, call_site={cs})"
            );
            process::exit(101);
        }
        code if code == AotTrapKind::InvalidClampBounds as u32 => {
            let (lo, hi, type_code) = take_clamp_context().unwrap_or((0, 0, 0));
            let (lo, hi) = format_clamp_bounds(lo, hi, type_code);
            let ty = match type_code {
                1 => "i8",
                2 => "i16",
                3 => "i32",
                4 => "i64",
                5 => "u8",
                6 => "u16",
                7 => "u32",
                8 => "u64",
                9 => "f32",
                10 => "f64",
                _ => "number",
            };
            eprintln!(
                "avocet runtime error: E3025 invalid_clamp_bounds{site}: lo={lo}, hi={hi} ({ty}); expected non-NaN lo <= hi (trap_id={trap_id}, call_site={cs})"
            );
            process::exit(101);
        }
        code if code == AotTrapKind::PoolIdentityExhausted as u32 => {
            let (kind_code, op_code) = take_pool_exhaustion_context().unwrap_or((0, 0));
            let kind = match kind_code {
                1 => "pool_slot_identity_exhausted",
                2 => "pool_identity_exhausted",
                _ => "pool_identity_exhausted",
            };
            let op = match op_code {
                1 => "Pool.insert",
                2 => "Pool.new",
                3 => "Pool.with_capacity",
                _ => "Pool",
            };
            eprintln!(
                "avocet runtime error: E3026 {kind}: {op} (trap_id={trap_id}, call_site={cs})"
            );
            process::exit(101);
        }
        code if code == AotTrapKind::CallbackReleased as u32 => {
            "E3022: C called a callback after its release"
        }
        code if code == AotTrapKind::MapKeyNotFound as u32 => "E3099: map key not found",
        _ => "contract or assertion failed",
    };
    eprintln!("avocet runtime error: {cause}{site} (trap_id={trap_id}, call_site={cs})");
    process::exit(101);
}

fn format_clamp_bounds(lo: i64, hi: i64, type_code: i64) -> (String, String) {
    match type_code {
        1..=4 => (lo.to_string(), hi.to_string()),
        5 => ((lo as u8).to_string(), (hi as u8).to_string()),
        6 => ((lo as u16).to_string(), (hi as u16).to_string()),
        7 => ((lo as u32).to_string(), (hi as u32).to_string()),
        8 => ((lo as u64).to_string(), (hi as u64).to_string()),
        9 => (
            (f32::from_bits(lo as u32)).to_string(),
            (f32::from_bits(hi as u32)).to_string(),
        ),
        10 => (
            f64::from_bits(lo as u64).to_string(),
            f64::from_bits(hi as u64).to_string(),
        ),
        _ => (lo.to_string(), hi.to_string()),
    }
}

/// Returns `0` in AOT binaries (`avocet_aot_trap` terminates immediately on trap).
#[unsafe(no_mangle)]
pub extern "C" fn avocet_aot_has_trap() -> i64 {
    0
}

fn write_stdout(value: impl std::fmt::Display, newline: i64) {
    if newline != 0 {
        println!("{value}");
    } else {
        print!("{value}");
        // Native executables enter through a C main, so Rust's stdout cleanup
        // does not run when the program exits.
        std::io::Write::flush(&mut std::io::stdout()).expect("failed to flush stdout");
    }
}

/// Writes a Perceus heap string to stdout, appending LF when requested.
///
/// # Safety
/// `s` must be null or a valid Avocet string pointer returned by [`avocet_str_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_aot_print_str(s: *const u8, newline: i64) {
    let bytes = unsafe { avocet_str_bytes(s) };
    write_stdout(String::from_utf8_lossy(bytes), newline);
}

/// Writes a signed 64-bit integer to stdout, appending LF when requested.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_aot_print_i64(val: i64, newline: i64) {
    write_stdout(val, newline);
}

/// Writes a floating-point number to stdout, appending LF when requested.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_aot_print_f64(val: f64, newline: i64) {
    write_stdout(val, newline);
}

/// Writes a boolean to stdout, appending LF when requested.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_aot_print_bool(val: i64, newline: i64) {
    write_stdout(val != 0, newline);
}

/// Initializes the HAL with the four read-only sections of an Avocet fat binary.
///
/// # Safety
/// Each nonempty range must be mapped and immutable for the lifetime of the process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_aot_hal_init(
    manifest: *const u8,
    manifest_len: usize,
    ptx: *const u8,
    ptx_len: usize,
    spirv: *const u8,
    spirv_len: usize,
    msl: *const u8,
    msl_len: usize,
) {
    let sections = [
        (manifest, manifest_len),
        (ptx, ptx_len),
        (spirv, spirv_len),
        (msl, msl_len),
    ];
    avocet_hal::initialize(sections.map(|(ptr, len)| {
        if len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(ptr, len) }
        }
    }));
}

/// Tries a compiled element-wise GPU kernel and returns a materialized Avocet list.
/// A null result asks the generated caller to execute its CPU fallback.
///
/// # Safety
/// Inputs must be live Avocet lists (or null for an absent second input). The
/// capture array must contain the boxed scalars recorded for the kernel ID.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_aot_gpu_dispatch(
    id: usize,
    a: *const u8,
    b: *const u8,
    captures: *const u64,
) -> *mut u8 {
    use crate::collections::{AvocetList, list_elem_words, list_trace_id};
    use avocet_hal::{HalBuffer, HalError};
    use std::ptr::null_mut;

    let mut trace = avocet_hal::trace_dispatch(id);
    if let Some(trace) = &mut trace {
        trace.inputs(unsafe { [list_trace_id(a), list_trace_id(b)] });
    }
    let outcome = (|| {
        let layout = avocet_hal::kernel_layout(id).ok_or(HalError::InvalidKernel)?;
        let a_values = unsafe { list_elem_words(a) };
        let b_values = if layout.inputs.len() == 2 {
            Some(unsafe { list_elem_words(b) })
        } else {
            None
        };
        let (a_values, b_values) = (a_values.as_slice(), b_values.as_deref());
        let n = b_values.map_or(a_values.len(), |b| a_values.len().min(b.len()));
        let captures = if layout.captures.is_empty() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(captures, layout.captures.len()) }
        };
        let reuse = n != 0 && unsafe { crate::avocet_is_unique(a) && !crate::avocet_is_pinned(a) };
        let output =
            avocet_hal::dispatch_traced(id, n, captures, reuse, trace.as_mut(), |layout| {
                [Some(a_values), b_values]
                    .into_iter()
                    .flatten()
                    .zip(&layout.inputs)
                    .map(|(values, ty)| {
                        let width = ty.bytes();
                        let mut packed = Vec::with_capacity(n * width);
                        for value in &values[..n] {
                            packed.extend_from_slice(&value.to_le_bytes()[..width]);
                        }
                        HalBuffer::from_host(packed)
                    })
                    .collect()
            })?;
        Ok::<_, HalError>(output.map(|output| {
            // The output list packs its elements at the kernel's output width.
            let width = layout.output.bytes();
            let list = crate::collections::avocet_par_alloc_list_layout(n, width);
            let data = unsafe { (*list.cast::<AvocetList>()).data.cast::<u8>() };
            for (index, element) in output.chunks_exact(width).enumerate() {
                unsafe {
                    std::ptr::copy_nonoverlapping(element.as_ptr(), data.add(index * width), width)
                };
            }
            list
        }))
    })();
    if let Some(trace) = trace {
        let output = outcome.as_ref().ok().and_then(|list| *list);
        trace.finish(
            output.is_some(),
            output.map(|list| unsafe { list_trace_id(list) }),
            outcome.as_ref().err(),
            outcome.is_err() && avocet_hal::strict_gpu(),
        );
    }
    match outcome {
        Ok(Some(list)) => list,
        Err(err) if avocet_hal::strict_gpu() => {
            eprintln!("avocet GPU error: {err}");
            process::exit(102);
        }
        _ => null_mut(),
    }
}

/// Retains every C-ABI runtime symbol in the link unit so object files linked alongside
/// `avocet-rt` (`rlib` or `staticlib`) resolve all `avocet_*` references reliably.
#[inline(never)]
pub fn force_link() {
    let syms: [*const u8; 42] = [
        avocet_alloc as *const u8,
        avocet_free as *const u8,
        avocet_dup as *const u8,
        avocet_drop as *const u8,
        avocet_drop_reuse as *const u8,
        avocet_drop_reuse_sized as *const u8,
        avocet_alloc_at as *const u8,
        avocet_promote_atomic as *const u8,
        avocet_pin as *const u8,
        avocet_unpin as *const u8,
        avocet_str_new as *const u8,
        avocet_str_len as *const u8,
        avocet_str_eq as *const u8,
        avocet_str_concat as *const u8,
        avocet_str_append_owned as *const u8,
        avocet_str_from_i64 as *const u8,
        avocet_str_from_f64 as *const u8,
        avocet_str_from_bool as *const u8,
        avocet_str_contains as *const u8,
        avocet_str_starts_with as *const u8,
        avocet_str_drop as *const u8,
        avocet_list_new as *const u8,
        avocet_list_push as *const u8,
        avocet_list_len as *const u8,
        avocet_list_get as *const u8,
        avocet_list_set as *const u8,
        avocet_list_drop as *const u8,
        avocet_list_drop_str as *const u8,
        avocet_list_drop_lists as *const u8,
        avocet_list_drop_boxed as *const u8,
        avocet_list_dup_elems as *const u8,
        avocet_list_replace as *const u8,
        avocet_tagged_alloc as *const u8,
        avocet_tagged_new1 as *const u8,
        avocet_tagged_tag as *const u8,
        avocet_tagged_field as *const u8,
        avocet_tagged_drop as *const u8,
        avocet_deferred_pending as *const u8,
        avocet_drain_deferred as *const u8,
        avocet_drain_deferred_all as *const u8,
        avocet_drop_deferred as *const u8,
        avocet_enqueue_deferred_child as *const u8,
    ];
    let aot_syms: [*const u8; 20] = [
        avocet_aot_set_call_site as *const u8,
        avocet_aot_set_call_site_table as *const u8,
        avocet_aot_trap as *const u8,
        avocet_aot_trap_at as *const u8,
        avocet_aot_trap_in as *const u8,
        avocet_aot_trap_with_call_site as *const u8,
        avocet_record_pool_exhaustion_context as *const u8,
        avocet_trap_list_bounds as *const u8,
        avocet_trap_list_bounds_with_call_site as *const u8,
        avocet_aot_has_trap as *const u8,
        avocet_aot_print_str as *const u8,
        avocet_aot_print_i64 as *const u8,
        avocet_aot_print_f64 as *const u8,
        avocet_aot_print_bool as *const u8,
        avocet_drop_deferred_budget as *const u8,
        avocet_task_scope_enter as *const u8,
        avocet_task_scope_cancel as *const u8,
        avocet_task_is_cancelled as *const u8,
        avocet_task_sleep_ms as *const u8,
        avocet_task_scope_exit as *const u8,
    ];
    let simd_syms: [*const u8; 10] = [
        avocet_par_alloc_list as *const u8,
        avocet_par_scale_add_f64 as *const u8,
        avocet_par_scale_add_f32 as *const u8,
        avocet_par_map_affine_f64 as *const u8,
        avocet_par_zip_binop_f64 as *const u8,
        avocet_par_reduce_sum_f64 as *const u8,
        avocet_par_reduce_sum_f32 as *const u8,
        avocet_par_reduce_sum_i64 as *const u8,
        avocet_par_dot_f64 as *const u8,
        avocet_rt_target_arch as *const u8,
    ];
    // RFC-0004 C FFI support (Week 42): C-string views and scope / guard pinning.
    let ffi_syms: [*const u8; 7] = [
        avocet_str_as_c_str as *const u8,
        avocet_str_from_c as *const u8,
        avocet_c_strlen as *const u8,
        avocet_pin_enter as *const u8,
        avocet_pin_exit as *const u8,
        avocet_pin_guard_acquire as *const u8,
        avocet_pin_guard_release as *const u8,
    ];
    // RFC-0004 §3 Python FFI (Week 43): CPython is loaded at run time, never linked.
    let py_syms = [
        avocet_py_arg as *const u8,
        avocet_py_call as *const u8,
        avocet_py_getattr as *const u8,
        avocet_py_convert as *const u8,
        avocet_py_len as *const u8,
        avocet_py_as_buffer as *const u8,
        avocet_py_as_writable_buffer as *const u8,
        avocet_py_to_dlpack as *const u8,
        avocet_py_from_dlpack as *const u8,
        avocet_py_dlpack_to_list as *const u8,
        avocet_py_available as *const u8,
        avocet_py_free_threaded as *const u8,
        avocet_py_version as *const u8,
        avocet_py_err_message as *const u8,
        avocet_py_err_type as *const u8,
    ];
    // `std.core` / `std.collections` (Week 49): one table shared with the code generators.
    let core_syms: Vec<*const u8> = crate::core::CORE_FNS.iter().map(|f| f.addr).collect();
    #[cfg(feature = "map-counters")]
    black_box(&crate::values::AVOCET_RT_FEAT_MAP_COUNTERS_V1);
    black_box((syms, aot_syms, simd_syms, ffi_syms, py_syms, core_syms));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_site_table_lookup_and_formatting_follow_rules() {
        let file = b"case.avo";
        let entries = [
            CallSiteEntry {
                id: (2 << 20) | 1,
                line: 4,
                col: 13,
                file_len: 8,
                file_ptr: file.as_ptr(),
            },
            CallSiteEntry {
                id: (2 << 20) | 2,
                line: 9,
                col: 13,
                file_len: 8,
                file_ptr: file.as_ptr(),
            },
        ];

        assert_eq!(std::mem::offset_of!(CallSiteEntry, id), 0);
        assert_eq!(std::mem::offset_of!(CallSiteEntry, line), 4);
        assert_eq!(std::mem::offset_of!(CallSiteEntry, col), 8);
        assert_eq!(std::mem::offset_of!(CallSiteEntry, file_len), 12);
        assert_eq!(std::mem::offset_of!(CallSiteEntry, file_ptr), 16);

        // SAFETY: `entries` and `file` live until the table is reset at the end of this test.
        unsafe { avocet_aot_set_call_site_table(entries.as_ptr(), entries.len()) };

        let first = lookup_call_site((2 << 20) | 1).expect("entry 1");
        assert_eq!(
            first,
            SourceLocation {
                file: "case.avo",
                line: 4,
                col: 13
            }
        );
        assert_eq!(lookup_call_site(0), None);
        assert_eq!(lookup_call_site((9 << 20) | 1), None);

        let std_loc = Some(SourceLocation {
            file: "stdlib/std/par.avo",
            line: 49,
            col: 5,
        });
        let req =
            format_trap_with_call_site(AotTrapKind::Precondition.with_id(0), std_loc, Some(first));
        assert_eq!(
            req,
            "avocet runtime error: E3012: contract precondition failed at case.avo:4:13 (precondition defined at stdlib/std/par.avo:49:5)"
        );

        let req_unknown =
            format_trap_with_call_site(AotTrapKind::Precondition.with_id(0), std_loc, None);
        assert_eq!(
            req_unknown,
            "avocet runtime error: E3012: contract precondition failed at stdlib/std/par.avo:49:5"
        );

        let ens =
            format_trap_with_call_site(AotTrapKind::Postcondition.with_id(0), std_loc, Some(first));
        assert_eq!(
            ens,
            "avocet runtime error: E3013: contract postcondition failed at stdlib/std/par.avo:49:5 (called from case.avo:4:13)"
        );

        let ovf = format_trap_with_call_site(
            AotTrapKind::IntegerOverflow.with_id(0),
            std_loc,
            Some(first),
        );
        assert_eq!(
            ovf,
            "avocet runtime error: E3021: integer overflow at stdlib/std/par.avo:49:5 (called from case.avo:4:13)"
        );

        let ovf_unknown =
            format_trap_with_call_site(AotTrapKind::IntegerOverflow.with_id(0), std_loc, None);
        assert_eq!(
            ovf_unknown,
            "avocet runtime error: E3021: integer overflow at stdlib/std/par.avo:49:5"
        );

        let bounds = format_list_bounds_with_call_site(5, 2, std_loc, Some(first));
        assert_eq!(
            bounds,
            "E3023 index_out_of_bounds at stdlib/std/par.avo:49:5 (index=5, len=2) (called from case.avo:4:13)"
        );

        // Reset global table after unit test.
        unsafe { avocet_aot_set_call_site_table(std::ptr::null(), 0) };
    }
}
