//! Perceus-managed runtime representations for Avocet strings, dynamic lists/slices,
//! and tagged unions (`enum`, `Option<T>`, `Result<T, E>`) backed by `avocet_alloc`
//! and the 8-byte RFC-0001 `ObjHeader` (Week 21).

use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use std::mem::{align_of, size_of};
use std::ptr;
use std::slice;

use crate::alloc::{avocet_alloc, avocet_drop, avocet_drop_with_dtor, header_ptr_const};

// ============================================================================
// 1. Heap Strings: `[ObjHeader (8B) | len: u64 (8B) | utf8 bytes (len B) | NUL (1B)]`
//
// The trailing NUL is not part of `len`; it makes `s.as_c_str()` a zero-cost pointer to the
// bytes for C FFI (RFC-0004 §2.1, Week 42).
// ============================================================================

#[inline]
fn str_capacity(len: usize) -> usize {
    len.checked_next_power_of_two()
        .filter(|&capacity| capacity <= isize::MAX as usize / 2)
        .unwrap_or(len)
}

/// Payload bytes of a heap string: length word, byte capacity, and room for the NUL.
#[inline]
fn str_payload_size(len: usize) -> usize {
    size_of::<u64>() + str_capacity(len) + 1
}

pub(crate) fn checked_str_alloc_size(len: usize) -> Option<usize> {
    let payload_size = str_capacity(len).checked_add(size_of::<u64>() + 1)?;
    Layout::from_size_align(
        payload_size.checked_add(size_of::<u64>())?,
        align_of::<u64>(),
    )
    .ok()?;
    Some(payload_size)
}

/// Creates the same string payload as `avocet_str_new`, for the fallible Map ABI.
pub(crate) fn try_str_new(bytes: &[u8]) -> Option<ptr::NonNull<u8>> {
    let payload_size = checked_str_alloc_size(bytes.len())?;
    let payload = crate::alloc::try_alloc_object(payload_size, align_of::<u64>()).ok()?;
    unsafe {
        payload.cast::<u64>().as_ptr().write(bytes.len() as u64);
        let dest = payload.as_ptr().add(size_of::<u64>());
        ptr::copy_nonoverlapping(bytes.as_ptr(), dest, bytes.len());
        dest.add(bytes.len()).write(0);
    }
    Some(payload)
}

/// Returns the NUL-terminated byte pointer of an Avocet string (`s.as_c_str()`). Heap strings
/// always carry a trailing NUL, so this is a pointer offset with no allocation. Interior NUL
/// bytes truncate the string as seen by C.
///
/// # Safety
/// `s` must be null or a valid payload pointer returned by [`avocet_str_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_as_c_str(s: *const u8) -> *const u8 {
    if s.is_null() {
        return c"".as_ptr().cast();
    }
    unsafe { s.add(size_of::<u64>()) }
}

/// Copies a NUL-terminated C string into a new owned Avocet string (`ffi.View<str>.to_owned()`).
/// Invalid UTF-8 is replaced with U+FFFD; a null pointer yields the empty string.
///
/// # Safety
/// `p` must be null or point to a NUL-terminated byte string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_from_c(p: *const u8) -> *mut u8 {
    if p.is_null() {
        return unsafe { avocet_str_new(ptr::null(), 0) };
    }
    let bytes = unsafe { std::ffi::CStr::from_ptr(p.cast()) }.to_bytes();
    match std::str::from_utf8(bytes) {
        Ok(s) => unsafe { avocet_str_new(s.as_ptr(), s.len()) },
        Err(_) => {
            let lossy = String::from_utf8_lossy(bytes);
            unsafe { avocet_str_new(lossy.as_ptr(), lossy.len()) }
        }
    }
}

/// Byte length of a NUL-terminated C string (`ffi.View<str>.len()`); `0` for null.
///
/// # Safety
/// `p` must be null or point to a NUL-terminated byte string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_c_strlen(p: *const u8) -> i64 {
    if p.is_null() {
        return 0;
    }
    unsafe { std::ffi::CStr::from_ptr(p.cast()) }
        .to_bytes()
        .len() as i64
}

/// Allocates a Perceus heap string buffer of `len` bytes with header, length word, and trailing
/// NUL initialized; caller must initialize the `len` UTF-8 bytes at `payload + 8`.
#[inline]
pub(crate) fn alloc_str_uninit(len: usize) -> *mut u8 {
    let payload_size = str_payload_size(len);
    let payload = crate::alloc::alloc_inline(payload_size, align_of::<u64>());
    unsafe {
        *(payload as *mut u64) = len as u64;
        *payload.add(size_of::<u64>() + len) = 0;
    }
    payload
}

/// Allocates a new Perceus heap string copying `len` UTF-8 bytes from `ptr`.
///
/// # Safety
/// If `len > 0`, `ptr` must be valid for reads of `len` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_new(ptr: *const u8, len: usize) -> *mut u8 {
    let payload = alloc_str_uninit(len);
    unsafe {
        if len > 0 && !ptr.is_null() {
            ptr::copy_nonoverlapping(ptr, payload.add(size_of::<u64>()), len);
        }
    }
    payload
}

/// Returns the byte length of an Avocet heap string (`0` if null).
///
/// # Safety
/// `s` must be null or a valid payload pointer returned by [`avocet_str_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_len(s: *const u8) -> i64 {
    if s.is_null() {
        return 0;
    }
    unsafe { *(s as *const u64) as i64 }
}

/// Helper returning a Rust `&[u8]` view over an Avocet heap string payload.
///
/// # Safety
/// `s` must be null or a valid payload pointer returned by [`avocet_str_new`].
#[inline]
pub unsafe fn avocet_str_bytes<'a>(s: *const u8) -> &'a [u8] {
    if s.is_null() {
        return &[];
    }
    unsafe {
        let len = *(s as *const u64) as usize;
        let data = s.add(size_of::<u64>());
        slice::from_raw_parts(data, len)
    }
}

/// Returns `1` if two Avocet heap strings have identical UTF-8 bytes, `0` otherwise.
///
/// # Safety
/// `a` and `b` must be null or valid Avocet string pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_eq(a: *const u8, b: *const u8) -> i64 {
    let ba = unsafe { avocet_str_bytes(a) };
    let bb = unsafe { avocet_str_bytes(b) };
    i64::from(ba == bb)
}

/// Concatenates two Avocet heap strings into a freshly allocated Perceus heap string.
///
/// # Safety
/// `a` and `b` must be null or valid Avocet string pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_concat(a: *const u8, b: *const u8) -> *mut u8 {
    let ba = unsafe { avocet_str_bytes(a) };
    let bb = unsafe { avocet_str_bytes(b) };
    let total = ba.len() + bb.len();
    let payload = alloc_str_uninit(total);
    unsafe {
        let dst = payload.add(size_of::<u64>());
        if !ba.is_empty() {
            ptr::copy_nonoverlapping(ba.as_ptr(), dst, ba.len());
        }
        if !bb.is_empty() {
            ptr::copy_nonoverlapping(bb.as_ptr(), dst.add(ba.len()), bb.len());
        }
    }
    payload
}

/// Concatenates two strings and consumes the caller's reference to the left string.
///
/// # Safety
/// `a` must be null or a valid owned string pointer. `b` must be null or a valid string
/// pointer held live through the call. It may alias `a`, including borrowing that reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_append_owned(a: *mut u8, b: *const u8) -> *mut u8 {
    // The zero header also rules out static, atomic, and pinned values.
    if !a.is_null() && unsafe { (*header_ptr_const(a)).load_raw() } == 0 {
        if b.is_null() {
            return a;
        }
        let suffix_len = unsafe { b.cast::<u64>().read() } as usize;
        if suffix_len == 0 {
            return a;
        }
        let len = unsafe { a.cast::<u64>().read() } as usize;
        let Some(total) = len.checked_add(suffix_len) else {
            return unsafe { avocet_str_append_owned_slow(a, b) };
        };
        // Fast power-of-two capacity check matching `str_capacity(len)`:
        // - for `len > 0` and `total <= isize::MAX / 2`, `total <= next_power_of_two(len)` iff
        //   `((len - 1) ^ (total - 1)) < len`.
        // - for `len == 0`, `str_capacity(0) == 1`, so `suffix_len == 1` fits in place.
        let fits = total <= isize::MAX as usize / 2
            && if len == 0 {
                suffix_len == 1
            } else {
                ((len - 1) ^ (total - 1)) < len
            };
        if fits {
            unsafe {
                // Copy small suffixes inline so the fast path stays a leaf with no stack frame
                // or callee-saved spills; larger suffixes tail-call out of line (4 register args).
                if suffix_len <= 8 {
                    let dst = a.add(size_of::<u64>() + len);
                    let src = b.add(size_of::<u64>());
                    let mut i = 0;
                    while i < suffix_len {
                        dst.add(i).write(src.add(i).read());
                        i += 1;
                    }
                    dst.add(suffix_len).write(0);
                    a.cast::<u64>().write(total as u64);
                    return a;
                }
                return avocet_str_append_in_place_large(a, b, len, suffix_len);
            }
        }
    }
    unsafe { avocet_str_append_owned_slow(a, b) }
}

#[inline(never)]
unsafe fn avocet_str_append_in_place_large(
    a: *mut u8,
    b: *const u8,
    len: usize,
    suffix_len: usize,
) -> *mut u8 {
    unsafe {
        let dst = a.add(size_of::<u64>() + len);
        let src = b.add(size_of::<u64>());
        // Even for self-append, the source ends where the destination begins.
        ptr::copy_nonoverlapping(src, dst, suffix_len);
        dst.add(suffix_len).write(0);
        a.cast::<u64>().write((len + suffix_len) as u64);
    }
    a
}

#[cold]
#[inline(never)]
unsafe fn avocet_str_append_owned_slow(a: *mut u8, b: *const u8) -> *mut u8 {
    unsafe {
        let result = avocet_str_concat(a, b);
        avocet_str_drop(a);
        result
    }
}

/// Formats an `i64` into a Perceus heap string without an intermediate `String` allocation.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_str_from_i64(val: i64) -> *mut u8 {
    let mut buf = [0u8; 24];
    let neg = val < 0;
    let mut n = val.unsigned_abs();
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if neg {
        pos -= 1;
        buf[pos] = b'-';
    }
    let bytes = &buf[pos..];
    unsafe { avocet_str_new(bytes.as_ptr(), bytes.len()) }
}

/// Formats an `f64` into a Perceus heap string (matching Avocet canonical display).
#[unsafe(no_mangle)]
pub extern "C" fn avocet_str_from_f64(val: f64) -> *mut u8 {
    let s = val.to_string();
    unsafe { avocet_str_new(s.as_ptr(), s.len()) }
}

/// Formats a `bool` (`0` = false, non-zero = true) into a Perceus heap string.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_str_from_bool(val: i64) -> *mut u8 {
    let s = if val != 0 { "true" } else { "false" };
    unsafe { avocet_str_new(s.as_ptr(), s.len()) }
}

/// Returns `1` if `haystack` contains `needle`, `0` otherwise.
///
/// # Safety
/// `haystack` and `needle` must be null or valid Avocet string pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_contains(haystack: *const u8, needle: *const u8) -> i64 {
    let h = std::str::from_utf8(unsafe { avocet_str_bytes(haystack) }).unwrap_or("");
    let n = std::str::from_utf8(unsafe { avocet_str_bytes(needle) }).unwrap_or("");
    i64::from(h.contains(n))
}

/// Returns `1` if `s` starts with `prefix`, `0` otherwise.
///
/// # Safety
/// `s` and `prefix` must be null or valid Avocet string pointers.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_starts_with(s: *const u8, prefix: *const u8) -> i64 {
    let hs = std::str::from_utf8(unsafe { avocet_str_bytes(s) }).unwrap_or("");
    let p = std::str::from_utf8(unsafe { avocet_str_bytes(prefix) }).unwrap_or("");
    i64::from(hs.starts_with(p))
}

/// Drops a Perceus heap string, freeing its buffer if last owner.
///
/// # Safety
/// `s` must be null or a valid payload pointer returned by [`avocet_str_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_str_drop(s: *mut u8) -> bool {
    if s.is_null() {
        return false;
    }
    let len = unsafe { *(s as *const u64) as usize };
    unsafe { avocet_drop(s, str_payload_size(len), align_of::<u64>()) }
}

// ============================================================================
// 2. Heap Dynamic Lists / Slices: `AvocetList { len, cap, data: *mut i64 }`
// ============================================================================

#[repr(C)]
pub(crate) struct AvocetList {
    pub(crate) len: usize,
    pub(crate) cap: usize,
    pub(crate) data: *mut i64,
    trace_id: std::sync::atomic::AtomicU64,
    pub(crate) stride: usize,
}

/// Byte offset of the list length in the stable native list header layout.
pub const AVOCET_LIST_LEN_OFFSET: usize = std::mem::offset_of!(AvocetList, len);
/// Byte offset of list capacity in the stable native list header layout.
pub const AVOCET_LIST_CAP_OFFSET: usize = std::mem::offset_of!(AvocetList, cap);
/// Byte offset of the list element-buffer pointer in the stable native list header layout.
pub const AVOCET_LIST_DATA_OFFSET: usize = std::mem::offset_of!(AvocetList, data);

fn list_buffer_layout(cap: usize, stride: usize) -> Layout {
    Layout::from_size_align(
        cap.checked_mul(stride)
            .expect("avocet-rt: list capacity overflow"),
        align_of::<i64>(),
    )
    .expect("avocet-rt: invalid list buffer layout")
}

/// A process-unique diagnostic ID independent of allocator address reuse.
pub(crate) unsafe fn list_trace_id(list: *const u8) -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    if list.is_null() {
        return 0;
    }
    let id = unsafe { &(*list.cast::<AvocetList>()).trace_id };
    let current = id.load(Relaxed);
    if current != 0 {
        return current;
    }
    let next = NEXT.fetch_add(1, Relaxed);
    id.compare_exchange(0, next, Relaxed, Relaxed)
        .map_or_else(|other| other, |_| next)
}

/// The element stride of `list` in bytes (`8` for null).
///
/// # Safety
/// `list` must be null or a valid list.
pub(crate) unsafe fn list_stride(list: *const u8) -> usize {
    if list.is_null() {
        size_of::<i64>()
    } else {
        unsafe { (*(list as *const AvocetList)).stride }
    }
}

/// Reads one scalar element of `stride` bytes (1, 2, 4 or 8), zero-extended. Narrow scalar
/// lists (`[u8]`, `[i32]`, `[f32]`, ...) store their elements at their C size (Week 91).
///
/// # Safety
/// `src` must point to `stride` readable bytes.
#[inline]
pub(crate) unsafe fn read_elem_bits(src: *const u8, stride: usize) -> u64 {
    unsafe {
        match stride {
            1 => u64::from(*src),
            2 => u64::from(src.cast::<u16>().read_unaligned()),
            4 => u64::from(src.cast::<u32>().read_unaligned()),
            _ => src.cast::<u64>().read_unaligned(),
        }
    }
}

/// Writes the low `stride` bytes (1, 2, 4 or 8) of `bits`.
///
/// # Safety
/// `dest` must point to `stride` writable bytes.
#[inline]
pub(crate) unsafe fn write_elem_bits(dest: *mut u8, stride: usize, bits: u64) {
    unsafe {
        match stride {
            1 => *dest = bits as u8,
            2 => dest.cast::<u16>().write_unaligned(bits as u16),
            4 => dest.cast::<u32>().write_unaligned(bits as u32),
            _ => dest.cast::<u64>().write_unaligned(bits),
        }
    }
}

/// The elements of a scalar list as zero-extended words, whatever their stride.
///
/// # Safety
/// `list` must be null or a valid list whose stride is at most 8.
pub(crate) unsafe fn list_elem_words(list: *const u8) -> Vec<i64> {
    if list.is_null() {
        return Vec::new();
    }
    let l = unsafe { &*(list as *const AvocetList) };
    if l.stride == size_of::<i64>() {
        return unsafe { list_elems_raw(list) }.to_vec();
    }
    (0..l.len)
        .map(|i| unsafe { read_elem_bits(l.data.cast::<u8>().add(i * l.stride), l.stride) } as i64)
        .collect()
}

/// A new list of `stride`-byte scalar elements holding the low bytes of each word.
pub(crate) fn list_from_words(stride: usize, words: &[i64]) -> *mut u8 {
    let list = avocet_list_new_layout(words.len(), stride);
    let l = unsafe { &mut *(list as *mut AvocetList) };
    for (i, word) in words.iter().enumerate() {
        unsafe {
            write_elem_bits(
                l.data.cast::<u8>().add(i * l.stride),
                l.stride,
                *word as u64,
            )
        };
    }
    l.len = words.len();
    list
}

/// Returns a raw slice view of the 64-bit elements stored inside an `AvocetList`.
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`].
#[inline]
pub(crate) unsafe fn list_elems_raw<'a>(list: *const u8) -> &'a [i64] {
    if list.is_null() {
        return &[];
    }
    let l = unsafe { &*(list as *const AvocetList) };
    if l.len == 0 || l.data.is_null() {
        &[]
    } else {
        unsafe { slice::from_raw_parts(l.data, l.len) }
    }
}

/// Allocates a Perceus heap list pre-sized to `len` elements (`len == cap == n`) with
/// uninitialized backing storage for SIMD kernels and `std.par` bulk materialization.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_par_alloc_list(len: usize) -> *mut u8 {
    avocet_par_alloc_list_layout(len, size_of::<i64>())
}

/// Allocates a list with `len` elements using the requested inline element stride.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_par_alloc_list_layout(len: usize, stride: usize) -> *mut u8 {
    let stride = stride.max(1);
    let payload = avocet_alloc(size_of::<AvocetList>(), align_of::<AvocetList>());
    let data = if len > 0 {
        let layout = list_buffer_layout(len, stride);
        let raw = unsafe { alloc(layout) as *mut i64 };
        if raw.is_null() {
            handle_alloc_error(layout);
        }
        raw
    } else {
        ptr::null_mut()
    };
    unsafe {
        ptr::write(
            payload as *mut AvocetList,
            AvocetList {
                len,
                cap: len,
                data,
                trace_id: Default::default(),
                stride,
            },
        );
    }
    crate::alloc::register_alloc_dtor(payload, drop_list_buffer);
    payload
}

/// Allocates a new Perceus heap list with initial capacity `cap`.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_list_new(cap: usize) -> *mut u8 {
    avocet_list_new_layout(cap, size_of::<i64>())
}

/// Allocates a list whose inline element representation uses `stride` bytes.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_list_new_layout(cap: usize, stride: usize) -> *mut u8 {
    let stride = stride.max(1);
    let payload = avocet_alloc(size_of::<AvocetList>(), align_of::<AvocetList>());
    let data = if cap > 0 {
        let layout = list_buffer_layout(cap, stride);
        let raw = unsafe { alloc(layout) as *mut i64 };
        if raw.is_null() {
            handle_alloc_error(layout);
        }
        raw
    } else {
        ptr::null_mut()
    };
    unsafe {
        ptr::write(
            payload as *mut AvocetList,
            AvocetList {
                len: 0,
                cap,
                data,
                trace_id: Default::default(),
                stride,
            },
        );
    }
    crate::alloc::register_alloc_dtor(payload, drop_list_buffer);
    payload
}

/// A new heap list holding the elements of `list`, for MVS copy-on-write: an update of a
/// shared list goes to a copy of its own. Elements are copied as words, so a list of heap values
/// shares them with `list`; the caller then takes a reference to each
/// ([`avocet_list_dup_elems`]).
///
/// # Safety
/// `list` must be null or a valid list (a heap list or a stack list of the same layout).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_copy(list: *const u8) -> *mut u8 {
    let len = unsafe { avocet_list_len(list) } as usize;
    let stride = if list.is_null() {
        size_of::<i64>()
    } else {
        unsafe { (*(list as *const AvocetList)).stride }
    };
    let copy = avocet_list_new_layout(len, stride);
    if len > 0 {
        let src = unsafe { &*(list as *const AvocetList) };
        let dst = unsafe { &mut *(copy as *mut AvocetList) };
        unsafe {
            ptr::copy_nonoverlapping(
                src.data.cast::<u8>(),
                dst.data.cast::<u8>(),
                len * src.stride,
            )
        };
        dst.len = len;
    }
    copy
}

/// Appends one inline value copied from `value`, whose bytes are described by the list stride.
///
/// # Safety
/// `list` must be a live list and `value` must point to at least `size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_push_bytes(list: *mut u8, value: *const u8, size: usize) {
    if list.is_null() || value.is_null() {
        return;
    }
    let l = unsafe { &mut *(list as *mut AvocetList) };
    assert!(
        size <= l.stride,
        "list value exceeds its declared element stride"
    );
    if l.len == l.cap {
        let new_cap = if l.cap == 0 { 4 } else { l.cap * 2 };
        let new_layout = list_buffer_layout(new_cap, l.stride);
        let new_data = unsafe { alloc(new_layout) as *mut i64 };
        if new_data.is_null() {
            handle_alloc_error(new_layout);
        }
        if l.len > 0 && !l.data.is_null() {
            unsafe {
                ptr::copy_nonoverlapping(
                    l.data.cast::<u8>(),
                    new_data.cast::<u8>(),
                    l.len * l.stride,
                )
            };
        }
        if l.cap > 0 && !l.data.is_null() {
            let old_layout = list_buffer_layout(l.cap, l.stride);
            if !crate::pin::park_list_buffer_if_pinned(list, l.data, old_layout) {
                unsafe { dealloc(l.data.cast::<u8>(), old_layout) };
            }
        }
        l.data = new_data;
        l.cap = new_cap;
    }
    let dest = unsafe { l.data.cast::<u8>().add(l.len * l.stride) };
    unsafe {
        ptr::write_bytes(dest, 0, l.stride);
        ptr::copy_nonoverlapping(value, dest, size);
    }
    l.len += 1;
}

/// Copies one inline list value into the caller's buffer; out-of-range reads produce zero bytes.
///
/// # Safety
/// `value_out` must point to at least `size` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_get_bytes(
    list: *const u8,
    idx: i64,
    value_out: *mut u8,
    size: usize,
) {
    if value_out.is_null() {
        return;
    }
    unsafe { ptr::write_bytes(value_out, 0, size) };
    if list.is_null() || idx < 0 {
        return;
    }
    let l = unsafe { &*(list as *const AvocetList) };
    let index = idx as usize;
    if index >= l.len || size > l.stride {
        return;
    }
    let src = unsafe { l.data.cast::<u8>().add(index * l.stride) };
    unsafe { ptr::copy_nonoverlapping(src, value_out, size) };
}

/// Replaces one inline list value from `value`, leaving out-of-range writes unchanged.
///
/// # Safety
/// `value` must point to at least `size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_set_bytes(
    list: *mut u8,
    idx: i64,
    value: *const u8,
    size: usize,
) {
    if list.is_null() || idx < 0 || value.is_null() {
        return;
    }
    let l = unsafe { &mut *(list as *mut AvocetList) };
    let index = idx as usize;
    if index >= l.len || size > l.stride {
        return;
    }
    if let Some(fresh) = unsafe {
        crate::pin::detach_list_buffer_if_pinned_layout(list, l.data, l.len, l.cap, l.stride)
    } {
        l.data = fresh;
    }
    let dest = unsafe { l.data.cast::<u8>().add(index * l.stride) };
    unsafe {
        ptr::write_bytes(dest, 0, l.stride);
        ptr::copy_nonoverlapping(value, dest, size);
    }
}

/// Inserts one inline value at `idx`, shifting later elements one slot to the right.
/// Returns 1 on success and 0 when the index or value layout is invalid. The caller owns
/// `value` and is responsible for retaining any references represented by its bytes.
///
/// # Safety
/// `list` must be a live list and `value` must point to at least `size` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_insert_bytes(
    list: *mut u8,
    idx: i64,
    value: *const u8,
    size: usize,
) -> i64 {
    if list.is_null() || value.is_null() || idx < 0 {
        return 0;
    }
    let l = unsafe { &mut *(list as *mut AvocetList) };
    let index = idx as usize;
    if index > l.len || size > l.stride {
        return 0;
    }
    if let Some(fresh) = unsafe {
        crate::pin::detach_list_buffer_if_pinned_layout(list, l.data, l.len, l.cap, l.stride)
    } {
        l.data = fresh;
    }
    if l.len == l.cap {
        let new_cap = if l.cap == 0 { 4 } else { l.cap * 2 };
        let new_layout = list_buffer_layout(new_cap, l.stride);
        let new_data = unsafe { alloc(new_layout) as *mut i64 };
        if new_data.is_null() {
            handle_alloc_error(new_layout);
        }
        if l.len > 0 {
            unsafe {
                ptr::copy_nonoverlapping(
                    l.data.cast::<u8>(),
                    new_data.cast::<u8>(),
                    l.len * l.stride,
                )
            };
        }
        if l.cap > 0 && !l.data.is_null() {
            let old_layout = list_buffer_layout(l.cap, l.stride);
            if !crate::pin::park_list_buffer_if_pinned(list, l.data, old_layout) {
                unsafe { dealloc(l.data.cast::<u8>(), old_layout) };
            }
        }
        l.data = new_data;
        l.cap = new_cap;
    }
    let data = l.data.cast::<u8>();
    unsafe {
        let at = data.add(index * l.stride);
        ptr::copy(at, at.add(l.stride), (l.len - index) * l.stride);
        ptr::write_bytes(at, 0, l.stride);
        ptr::copy_nonoverlapping(value, at, size);
    }
    l.len += 1;
    1
}

/// Moves one inline value out of a list and shifts later elements one slot to the left.
/// Returns 1 when an element was removed and 0 for an invalid or out-of-range index.
///
/// # Safety
/// `value_out` must point to at least `size` writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_remove_bytes(
    list: *mut u8,
    idx: i64,
    value_out: *mut u8,
    size: usize,
) -> i64 {
    if value_out.is_null() {
        return 0;
    }
    unsafe { ptr::write_bytes(value_out, 0, size) };
    if list.is_null() || idx < 0 {
        return 0;
    }
    let l = unsafe { &mut *(list as *mut AvocetList) };
    let index = idx as usize;
    if index >= l.len || size > l.stride {
        return 0;
    }
    if let Some(fresh) = unsafe {
        crate::pin::detach_list_buffer_if_pinned_layout(list, l.data, l.len, l.cap, l.stride)
    } {
        l.data = fresh;
    }
    let data = l.data.cast::<u8>();
    unsafe {
        let at = data.add(index * l.stride);
        ptr::copy_nonoverlapping(at, value_out, size);
        ptr::copy(at.add(l.stride), at, (l.len - index - 1) * l.stride);
        ptr::write_bytes(data.add((l.len - 1) * l.stride), 0, l.stride);
    }
    l.len -= 1;
    1
}

/// MVS copy-on-write of a list, for generated code without a list layout of its own (the LLVM
/// IR of the MLIR pipeline): `list` itself if it is unique, otherwise a copy
/// ([`avocet_list_copy`]) that takes a reference to each element when `elem_rc` is non-zero,
/// after releasing the caller's reference to the original, which keeps its other owners. A
/// pinned list whose only owner is the caller is not changed in place: its elements move to a
/// fresh list and the original is parked until its final unpin (RFC-0004 rule 2). Generated
/// code stores elements directly into the returned list, so this is its only pin check.
///
/// # Safety
/// `list` must be null or a valid list whose elements, when `elem_rc != 0`, are null or live
/// Avocet payloads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_cow_list(list: *mut u8, elem_rc: i64) -> *mut u8 {
    if list.is_null() {
        return list;
    }
    let hdr = unsafe { &*crate::alloc::header_ptr_const(list) };
    // Only a thread-local list with one owner and no pin has a zero header: the common case.
    if hdr.load_raw() == 0 {
        return list;
    }
    unsafe { avocet_cow_list_slow(list, elem_rc) }
}

/// Slow path of [`avocet_cow_list`] for non-zero headers (shared, atomic, or pinned lists).
/// Kept out of line so the common unique-list fast path stays a leaf with no register spills.
#[cold]
#[inline(never)]
unsafe fn avocet_cow_list_slow(list: *mut u8, elem_rc: i64) -> *mut u8 {
    let hdr = unsafe { &*crate::alloc::header_ptr_const(list) };
    if hdr.is_unique() {
        if hdr.is_pinned()
            && let Some(fresh) = unsafe { move_out_of_pinned_list(list) }
        {
            return fresh;
        }
        return list;
    }
    let copy = unsafe { avocet_list_copy(list) };
    if elem_rc != 0 {
        unsafe { avocet_list_dup_elems(copy) };
    }
    // SAFETY: the caller owns a reference to `list`, and `copy` one to each of its elements.
    unsafe { release_copied_list(list, elem_rc) };
    copy
}

/// Releases the caller's reference to a list it has just copied. The other owners of a
/// shared-atomic list can release theirs while it is copied, so this may be the last one: the
/// list then gives up its references to its elements, which the copy keeps alive, and is freed
/// with its buffer, or parked without elements to release while it is pinned.
///
/// # Safety
/// `list` must be a live list of which the caller owns a reference. When `elem_rc != 0`, its
/// elements must be null or live payloads, and another live object must own a reference to
/// each ([`avocet_list_dup_elems`]).
unsafe fn release_copied_list(list: *mut u8, elem_rc: i64) {
    use crate::header::DropAction;

    // SAFETY: the caller owns a reference to the live list.
    let hdr = unsafe { &*crate::alloc::header_ptr_const(list) };
    if hdr.drop_ref() == DropAction::Alive {
        return;
    }
    let l = unsafe { &*(list as *const AvocetList) };
    // The elements that `avocet_list_dup_elems` takes a reference to.
    if elem_rc != 0 && l.stride == size_of::<i64>() {
        for i in 0..l.len {
            // SAFETY: an element is null or live, and the copy's reference outlives this one.
            unsafe {
                let elem = *l.data.add(i) as *const u8;
                if !elem.is_null() {
                    let action = (*crate::alloc::header_ptr_const(elem)).drop_ref();
                    debug_assert!(action == DropAction::Alive, "the copy owns the element");
                }
            }
        }
    }
    let (size, align) = (size_of::<AvocetList>(), align_of::<AvocetList>());
    // SAFETY: this was the last reference, and the list owns only its buffer any more.
    unsafe {
        if !hdr.is_pinned()
            || !crate::pin::park_with_dtor(list, size, align, Some(drop_list_buffer))
        {
            drop_list_buffer(list);
            crate::alloc::avocet_free(list, size, align);
        }
    }
}

/// Moves the elements of a pinned list whose caller is its only owner to a fresh list and parks
/// the original, whose buffer foreign code may still read, until its final unpin. The parked
/// list frees its buffer without releasing the elements, which the fresh list owns. Returns
/// `None`, changing nothing, if the list is no longer pinned.
///
/// # Safety
/// `list` must be a live, uniquely owned heap list.
#[cold]
#[inline(never)]
unsafe fn move_out_of_pinned_list(list: *mut u8) -> Option<*mut u8> {
    let fresh = unsafe { avocet_list_copy(list) };
    if crate::pin::park_with_dtor(
        list,
        size_of::<AvocetList>(),
        align_of::<AvocetList>(),
        Some(drop_list_buffer),
    ) {
        return Some(fresh);
    }
    // Frees the copied words only: `list` still owns the elements.
    unsafe { avocet_list_drop(fresh) };
    None
}

/// Appends a 64-bit value to `list`, growing its backing buffer if necessary.
///
/// # Safety
/// `list` must be a valid pointer returned by [`avocet_list_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_push(list: *mut u8, val: i64) {
    if list.is_null() {
        return;
    }
    let l = unsafe { &mut *(list as *mut AvocetList) };
    if l.len == l.cap {
        let new_cap = if l.cap == 0 { 4 } else { l.cap * 2 };
        let new_layout = list_buffer_layout(new_cap, l.stride);
        let new_data = unsafe { alloc(new_layout) as *mut i64 };
        if new_data.is_null() {
            handle_alloc_error(new_layout);
        }
        if l.len > 0 && !l.data.is_null() {
            unsafe {
                ptr::copy_nonoverlapping(
                    l.data.cast::<u8>(),
                    new_data.cast::<u8>(),
                    l.len * l.stride,
                )
            };
        }
        if l.cap > 0 && !l.data.is_null() {
            let old_layout = list_buffer_layout(l.cap, l.stride);
            // RFC-0004 rule 2: foreign code may hold the old buffer address; park it until
            // the final unpin instead of freeing it under the callee.
            if !crate::pin::park_list_buffer_if_pinned(list, l.data, old_layout) {
                unsafe { dealloc(l.data as *mut u8, old_layout) };
            }
        }
        l.data = new_data;
        l.cap = new_cap;
    }
    unsafe {
        write_elem_bits(
            l.data.cast::<u8>().add(l.len * l.stride),
            l.stride,
            val as u64,
        )
    };
    l.len += 1;
}

/// Returns the number of elements in `list` (`0` if null).
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_len(list: *const u8) -> i64 {
    if list.is_null() {
        return 0;
    }
    unsafe { (*(list as *const AvocetList)).len as i64 }
}

/// Returns the first element address of a live list, or null when its buffer is not allocated.
///
/// # Safety
/// `list` must be null or a valid pointer to an Avocet list value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_data(list: *const u8) -> *mut u8 {
    if list.is_null() {
        return ptr::null_mut();
    }
    unsafe { (*(list as *const AvocetList)).data.cast::<u8>() }
}

/// Reads the element at `idx` from `list` (returns `0` on out-of-bounds/null).
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_get(list: *const u8, idx: i64) -> i64 {
    if list.is_null() || idx < 0 {
        return 0;
    }
    let l = unsafe { &*(list as *const AvocetList) };
    let u = idx as usize;
    if u >= l.len {
        return 0;
    }
    unsafe { read_elem_bits(l.data.cast::<u8>().add(u * l.stride), l.stride) as i64 }
}

/// Writes `val` at `idx` in `list` (no-op on out-of-bounds/null).
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_set(list: *mut u8, idx: i64, val: i64) {
    if list.is_null() || idx < 0 {
        return;
    }
    let l = unsafe { &mut *(list as *mut AvocetList) };
    let u = idx as usize;
    if u >= l.len {
        return;
    }
    // RFC-0004 rule 2: never overwrite bytes a foreign callee is reading — copy the pinned
    // buffer first (CoW slow path) and mutate the copy.
    if let Some(fresh) = unsafe {
        crate::pin::detach_list_buffer_if_pinned_layout(list, l.data, l.len, l.cap, l.stride)
    } {
        l.data = fresh;
    }
    unsafe { write_elem_bits(l.data.cast::<u8>().add(u * l.stride), l.stride, val as u64) };
}

/// Writes `val` at `idx` in `list` and returns the element it displaces, which the caller
/// owns. An out-of-range or null write stores nothing and returns `val` itself, so the
/// caller releases the returned word either way.
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_replace(list: *mut u8, idx: i64, val: i64) -> i64 {
    if list.is_null() || idx < 0 {
        return val;
    }
    let l = unsafe { &mut *(list as *mut AvocetList) };
    let u = idx as usize;
    if u >= l.len {
        return val;
    }
    if let Some(fresh) = unsafe {
        crate::pin::detach_list_buffer_if_pinned_layout(list, l.data, l.len, l.cap, l.stride)
    } {
        l.data = fresh;
    }
    let slot = unsafe { l.data.cast::<u8>().add(u * l.stride) };
    let old = unsafe { read_elem_bits(slot, l.stride) };
    unsafe { write_elem_bits(slot, l.stride, val as u64) };
    old as i64
}

unsafe extern "C" fn drop_list_buffer(payload: *mut u8) {
    let l = unsafe { &mut *(payload as *mut AvocetList) };
    if l.cap > 0 && !l.data.is_null() {
        let layout = list_buffer_layout(l.cap, l.stride);
        unsafe { dealloc(l.data as *mut u8, layout) };
        l.data = ptr::null_mut();
        l.cap = 0;
        l.len = 0;
    }
}

/// Drops a Perceus heap list, freeing its backing buffer when the last owner drops.
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_drop(list: *mut u8) -> bool {
    unsafe {
        avocet_drop_with_dtor(
            list,
            size_of::<AvocetList>(),
            align_of::<AvocetList>(),
            Some(drop_list_buffer),
        )
    }
}

unsafe extern "C" fn drop_str_list_buffer(payload: *mut u8) {
    let l = unsafe { &*(payload as *const AvocetList) };
    for i in 0..l.len {
        unsafe { avocet_str_drop(*l.data.add(i) as *mut u8) };
    }
    unsafe { drop_list_buffer(payload) };
}

/// Drops a Perceus heap list of `str` elements: when the last owner drops, every element
/// string is released before the backing buffer is freed.
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`] whose elements are
/// all `str` payload pointers the list owns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_drop_str(list: *mut u8) -> bool {
    unsafe {
        avocet_drop_with_dtor(
            list,
            size_of::<AvocetList>(),
            align_of::<AvocetList>(),
            Some(drop_str_list_buffer),
        )
    }
}

unsafe extern "C" fn drop_list_list_buffer(payload: *mut u8) {
    let l = unsafe { &*(payload as *const AvocetList) };
    for i in 0..l.len {
        unsafe { avocet_list_drop(*l.data.add(i) as *mut u8) };
    }
    unsafe { drop_list_buffer(payload) };
}

unsafe extern "C" fn drop_str_list_list_buffer(payload: *mut u8) {
    let l = unsafe { &*(payload as *const AvocetList) };
    for i in 0..l.len {
        unsafe { avocet_list_drop_str(*l.data.add(i) as *mut u8) };
    }
    unsafe { drop_list_buffer(payload) };
}

/// Drops a Perceus heap list of lists (`[[i64]]`, or `[[str]]` when `strings` is set): when
/// the last owner drops, each inner list loses the outer list's reference before the backing
/// buffer is freed. Inner lists hold values or strings, so the release is two levels deep.
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`] whose elements are
/// all null or lists the list owns, of `str` elements when `strings` is set and of plain
/// values otherwise.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_drop_lists(list: *mut u8, strings: bool) -> bool {
    let dtor: unsafe extern "C" fn(*mut u8) = if strings {
        drop_str_list_list_buffer
    } else {
        drop_list_list_buffer
    };
    unsafe {
        avocet_drop_with_dtor(
            list,
            size_of::<AvocetList>(),
            align_of::<AvocetList>(),
            Some(dtor),
        )
    }
}

unsafe extern "C" fn drop_optional_string(payload: *mut u8) {
    unsafe { avocet_str_drop(avocet_tagged_field(payload, 0) as *mut u8) };
}

/// Releases a `str?` payload and its string when the last reference is gone.
///
/// # Safety
/// `value` must be null or an owned `Some(str)` box.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_optional_str_drop(value: *mut u8) {
    unsafe { avocet_drop_with_dtor(value, 16, 8, Some(drop_optional_string)) };
}

unsafe extern "C" fn drop_optional_string_list(payload: *mut u8) {
    let list = unsafe { &*payload.cast::<AvocetList>() };
    for index in 0..list.len {
        let item = unsafe { *list.data.add(index) } as *mut u8;
        unsafe { avocet_optional_str_drop(item) };
    }
    unsafe { drop_list_buffer(payload) };
}

unsafe extern "C" fn drop_optional_string_lists(payload: *mut u8) {
    let list = unsafe { &*payload.cast::<AvocetList>() };
    for index in 0..list.len {
        let row = unsafe { *list.data.add(index) } as *mut u8;
        unsafe { drop_list_with(row, drop_optional_string_list) };
    }
    unsafe { drop_list_buffer(payload) };
}

unsafe fn drop_list_with(list: *mut u8, drop: unsafe extern "C" fn(*mut u8)) {
    unsafe {
        avocet_drop_with_dtor(
            list,
            size_of::<AvocetList>(),
            align_of::<AvocetList>(),
            Some(drop),
        )
    };
}

/// Drops a list of rows, each a list of nullable strings.
///
/// # Safety
/// The pointer must be null or refer to a live, owned `[[str?]]`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_drop_optional_str_lists(list: *mut u8) {
    unsafe { drop_list_with(list, drop_optional_string_lists) };
}

/// Takes one more reference to every element of `list`. The `std.collections` runtime copies
/// element words into a new list (`reversed`, `slice`, `concat`, `sorted`); a list of heap
/// values then shares its elements, and each needs a reference of its own.
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`] whose elements are
/// all null or live Avocet payloads.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_dup_elems(list: *mut u8) {
    if list.is_null() {
        return;
    }
    let l = unsafe { &*(list as *const AvocetList) };
    if l.stride != size_of::<i64>() {
        return;
    }
    for i in 0..l.len {
        unsafe { crate::alloc::avocet_dup(*l.data.add(i) as *mut u8) };
    }
}

/// How a list's elements are released when its last owner drops.
#[derive(Copy, Clone)]
pub(crate) enum ListElems {
    /// Heap boxes of `size` bytes released through `scan` on the deferred free-list.
    Boxed {
        size: usize,
        scan: Option<crate::deferred::ChildScanFn>,
    },
    /// Heap boxes measured by `size` and released through `scan` on the deferred free-list.
    Sized {
        size: ElemSizeFn,
        scan: Option<crate::deferred::ChildScanFn>,
    },
    /// Slots released once each by a `drop_at` callback.
    DropAt(ElemDropAtFn),
}

/// Drops one reference to `list`. When it was the last, releases its elements, buffer and
/// header, or parks a pinned list with its elements until the final unpin (RFC-0004 rule 2).
/// Returns `true` if the list was freed.
///
/// # Safety
/// As [`avocet_list_drop_boxed`], [`avocet_list_drop_sized`] or
/// [`avocet_list_drop_with_drop_at`], whichever `elems` describes.
#[inline(always)]
unsafe fn drop_list_elems(list: *mut u8, elems: ListElems) -> bool {
    if list.is_null() {
        return false;
    }
    let hdr = unsafe { &*crate::alloc::header_ptr_const(list) };
    if hdr.drop_ref() == crate::header::DropAction::Alive {
        return false;
    }
    if hdr.is_pinned()
        && crate::pin::park_pinned_object(
            list,
            size_of::<AvocetList>(),
            align_of::<AvocetList>(),
            crate::pin::ParkedRelease::List(elems),
        )
    {
        return false;
    }
    unsafe { release_list(list, elems) };
    true
}

/// Releases the elements, buffer and header of `list`, whose last owner dropped, and drains
/// the deferred free-list the element release queued.
///
/// # Safety
/// `list` must be a live, unowned, unpinned list whose elements `elems` can release.
#[inline]
pub(crate) unsafe fn release_list(list: *mut u8, elems: ListElems) {
    if let ListElems::DropAt(drop_at) = elems {
        unsafe { crate::deferred::release_dead_drop_at_list(list, drop_at) };
        return;
    }
    let l = unsafe { &*(list as *const AvocetList) };
    match elems {
        ListElems::Boxed { size, scan } => {
            for i in 0..l.len {
                unsafe {
                    crate::deferred::avocet_enqueue_deferred_child(
                        *l.data.add(i) as *mut u8,
                        size,
                        8,
                        scan,
                    );
                }
            }
        }
        ListElems::Sized { size, scan } => {
            for i in 0..l.len {
                unsafe {
                    let elem = *l.data.add(i) as *mut u8;
                    if !elem.is_null() {
                        crate::deferred::avocet_enqueue_deferred_child(elem, size(elem), 8, scan);
                    }
                }
            }
        }
        ListElems::DropAt(_) => unreachable!(),
    }
    unsafe {
        drop_list_buffer(list);
        crate::alloc::avocet_free(list, size_of::<AvocetList>(), align_of::<AvocetList>());
    }
    crate::deferred::avocet_drain_deferred(usize::MAX);
}

/// Drops every slot of a `DropAt` list and frees its backing buffer and header without draining
/// the deferred free-list (the deferred runner drains around it).
///
/// # Safety
/// `list` must be a live, unowned, unpinned `AvocetList` whose `0..len` slots can each be
/// released once by `drop_at`.
pub(crate) unsafe fn reclaim_drop_at_list(list: *mut u8, drop_at: ElemDropAtFn) {
    let l = unsafe { &*(list as *const AvocetList) };
    let base = l.data.cast::<u8>();
    for i in 0..l.len {
        unsafe { drop_at(base.add(i * l.stride)) };
    }
    unsafe {
        drop_list_buffer(list);
        crate::alloc::avocet_free(list, size_of::<AvocetList>(), align_of::<AvocetList>());
    }
}

/// Drops a Perceus heap list whose elements are heap boxes of `elem_size` bytes (tuples,
/// records). When the last owner drops, each element loses the list's reference, the ones
/// that die are released through `elem_scan` on the deferred free-list, and the buffer is freed.
/// A pinned list is parked with its elements, which its final unpin releases.
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`] whose elements are
/// all null or live Avocet payloads of `(elem_size, 8)` that `elem_scan` can release.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_drop_boxed(
    list: *mut u8,
    elem_size: usize,
    elem_scan: Option<crate::deferred::ChildScanFn>,
) -> bool {
    unsafe {
        drop_list_elems(
            list,
            ListElems::Boxed {
                size: elem_size,
                scan: elem_scan,
            },
        )
    }
}

/// Returns the byte size of the heap box `elem`, a list element whose size depends on its
/// value (an enum box is one tag word and one word per payload of its variant).
pub type ElemSizeFn = unsafe extern "C" fn(elem: *mut u8) -> usize;

/// Drops a Perceus heap list whose elements are heap boxes of varying size, such as enum boxes
/// of variants with different payload counts. Like [`avocet_list_drop_boxed`], but each
/// element's size comes from `elem_size`.
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`] whose elements are
/// all live Avocet payloads that `elem_size` measures and `elem_scan` can release.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_drop_sized(
    list: *mut u8,
    elem_size: ElemSizeFn,
    elem_scan: Option<crate::deferred::ChildScanFn>,
) {
    unsafe {
        drop_list_elems(
            list,
            ListElems::Sized {
                size: elem_size,
                scan: elem_scan,
            },
        );
    }
}

/// Drops one element slot of a list using the `ValueDescriptorV1::drop_at` ABI (`fn(slot: *mut u8)`).
pub type ElemDropAtFn = unsafe extern "C" fn(slot: *mut u8);

/// Drops a Perceus heap list whose elements are released through a `drop_at` slot callback
/// (ADR-0025 Q1). Used for nested box lists (`[[(i64, str)]]`, `[[i64?]]`), lists of lists of
/// lists, and lists of managed runtime handles (`[Map<K, V>]`, `[Pool<T>]`).
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`] or
/// [`avocet_list_new_layout`] whose `0..len` slots can each be released once by `drop_at`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_drop_with_drop_at(list: *mut u8, drop_at: ElemDropAtFn) {
    unsafe {
        drop_list_elems(list, ListElems::DropAt(drop_at));
    }
}

unsafe extern "C" fn drop_str_pair(payload: *mut u8) {
    let fields = payload.cast::<*mut u8>();
    unsafe {
        avocet_str_drop(fields.read());
        avocet_str_drop(fields.add(1).read());
    }
}

/// # Safety
/// `list` is null or an Avocet list of pairs of strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_drop_str_pairs(list: *mut u8) {
    unsafe { avocet_list_drop_boxed(list, 16, Some(drop_str_pair)) };
}

unsafe extern "C" fn drop_closure_list_buffer(payload: *mut u8) {
    let l = unsafe { &*(payload as *const AvocetList) };
    for i in 0..l.len {
        unsafe { crate::values::avocet_closure_drop(*l.data.add(i) as *mut u8) };
    }
    unsafe { drop_list_buffer(payload) };
}

/// Drops a Perceus heap list of function values through the common deferred free-list: when
/// the last owner drops, every closure loses the list's reference before the backing buffer is
/// freed, keeping mixed list/closure chains in O(1) stack depth.
///
/// # Safety
/// `list` must be null or a valid pointer returned by [`avocet_list_new`] whose elements are
/// all closures from `avocet_closure_new_v1` the list owns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_list_drop_closures(list: *mut u8) {
    unsafe {
        crate::deferred::drop_deferred_inline(
            list,
            size_of::<AvocetList>(),
            align_of::<AvocetList>(),
            Some(drop_closure_list_buffer),
        );
    }
}

// ============================================================================
// 3. Uniform Tagged Union Boxes (`enum`, `Option<T>`, `Result<T, E>`)
//    Layout: `[ObjHeader (8B) | tag: i64 (8B) | field_0: i64 ... field_{k-1}: i64]`
// ============================================================================

/// Allocates a tagged union box with `tag` and `arity` 64-bit payload slots initialized to `0`.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_tagged_alloc(tag: i64, arity: usize) -> *mut u8 {
    let words = 1 + arity;
    let payload = avocet_alloc(words * size_of::<i64>(), align_of::<i64>());
    unsafe {
        let slots = payload as *mut i64;
        *slots = tag;
        for i in 1..words {
            *slots.add(i) = 0;
        }
    }
    payload
}

/// Allocates a 1-field tagged union box (e.g., `Some(v)`, `Ok(v)`, `Err(e)`, 1-arg enum variant).
#[unsafe(no_mangle)]
pub extern "C" fn avocet_tagged_new1(tag: i64, p0: i64) -> *mut u8 {
    let payload = crate::alloc::alloc_inline(2 * size_of::<i64>(), align_of::<i64>());
    unsafe {
        let slots = payload as *mut i64;
        *slots = tag;
        *slots.add(1) = p0;
    }
    payload
}

/// Reads the discriminant tag of a tagged union box (`-1` if null).
///
/// # Safety
/// `ptr` must be null or a valid pointer returned by [`avocet_tagged_alloc`] / [`avocet_tagged_new1`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_tagged_tag(ptr: *const u8) -> i64 {
    if ptr.is_null() {
        return -1;
    }
    unsafe { *(ptr as *const i64) }
}

/// Reads field `field_idx` (`0`-based, stored at word `1 + field_idx`) from a tagged union box.
///
/// # Safety
/// `ptr` must be a valid pointer with at least `field_idx + 1` payload fields.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_tagged_field(ptr: *const u8, field_idx: usize) -> i64 {
    if ptr.is_null() {
        return 0;
    }
    unsafe { *(ptr as *const i64).add(1 + field_idx) }
}

/// Drops a tagged union box allocated with `arity` payload fields.
///
/// # Safety
/// `ptr` must be null or a valid pointer returned by [`avocet_tagged_alloc`] / [`avocet_tagged_new1`]
/// with matching `arity` (`arity = 1` for [`avocet_tagged_new1`]).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_tagged_drop(ptr: *mut u8, arity: usize) -> bool {
    let words = 1 + arity;
    unsafe { avocet_drop(ptr, words * size_of::<i64>(), align_of::<i64>()) }
}

#[cfg(test)]
mod pin_cow_tests {
    use super::*;
    use crate::pin::{avocet_pin_enter, avocet_pin_exit, pin_stats, reset_pin_stats};

    #[test]
    fn wide_inline_list_push_get_set_and_copy_preserve_stride() {
        let _heap = crate::alloc::JitAllocScope::enter();
        unsafe {
            let list = avocet_list_new_layout(1, 16);
            let first = [0x1122_3344_5566_7788_u64, 0x99aa_bbcc_ddee_ff00];
            avocet_list_push_bytes(list, first.as_ptr().cast(), 16);

            let copy = avocet_list_copy(list);
            let second = [0xaabb_ccdd_eeff_0011_u64, 0x2233_4455_6677_8899];
            avocet_list_set_bytes(list, 0, second.as_ptr().cast(), 16);

            let mut actual = [0_u64; 2];
            avocet_list_get_bytes(list, 0, actual.as_mut_ptr().cast(), 16);
            assert_eq!(actual, second);
            avocet_list_get_bytes(copy, 0, actual.as_mut_ptr().cast(), 16);
            assert_eq!(actual, first);

            avocet_list_drop(list);
            avocet_list_drop(copy);
        }
    }

    #[test]
    fn narrow_inline_list_preserves_declared_stride() {
        let _heap = crate::alloc::JitAllocScope::enter();
        unsafe {
            let list = avocet_list_new_layout(2, 4);
            let first = 0x1122_3344_u32;
            let second = 0xaabb_ccdd_u32;
            avocet_list_push_bytes(list, (&first as *const u32).cast(), 4);
            avocet_list_push_bytes(list, (&second as *const u32).cast(), 4);
            assert_eq!((*(list as *const AvocetList)).stride, 4);
            let mut actual = 0_u32;
            avocet_list_get_bytes(list, 1, (&mut actual as *mut u32).cast(), 4);
            assert_eq!(actual, second);
            assert_eq!(
                avocet_list_data(list),
                (*(list as *const AvocetList)).data.cast()
            );
            avocet_list_drop(list);
        }
    }

    #[test]
    fn pinned_list_set_and_grow_keep_foreign_view_stable() {
        reset_pin_stats();
        unsafe {
            let list = avocet_list_new(2);
            avocet_list_push(list, 10);
            avocet_list_push(list, 20);
            let l = &*(list as *const AvocetList);
            let foreign_view = l.data as *const i64; // what a C callee received

            avocet_pin_enter(list);
            // Re-entrant mutation while pinned: CoW, the foreign buffer is untouched.
            avocet_list_set(list, 0, 99);
            assert_eq!(*foreign_view, 10, "pinned bytes must not change");
            assert_eq!(avocet_list_get(list, 0), 99, "Avocet sees its own write");
            // Growth while pinned: old buffer parked, not freed.
            avocet_list_push(list, 30);
            avocet_list_push(list, 40);
            avocet_list_push(list, 50);
            assert_eq!(*foreign_view.add(1), 20);
            assert!(avocet_pin_exit(list));

            assert_eq!(avocet_list_len(list), 5);
            assert_eq!(avocet_list_get(list, 4), 50);
            avocet_list_drop(list);
        }
        assert!(pin_stats().cow_detaches >= 2);
    }

    #[test]
    fn unpinned_list_set_stays_in_place() {
        unsafe {
            let list = avocet_list_new(1);
            avocet_list_push(list, 1);
            let before = (*(list as *const AvocetList)).data;
            avocet_list_set(list, 0, 2);
            assert_eq!((*(list as *const AvocetList)).data, before);
            avocet_list_drop(list);
        }
    }
}

#[cfg(test)]
mod copy_on_write_tests {
    use super::*;
    use crate::alloc::{AuditScope, avocet_alloc, avocet_drop, avocet_dup, avocet_header_raw};

    /// Copies a shared list and lets the other owner release its reference before the copier
    /// does. `heap` says whether the elements are heap values or plain words.
    fn release_after_the_other_owner(heap: bool, pinned: bool) {
        let audit = AuditScope::enter();
        let elem_rc = i64::from(heap);
        // SAFETY: every object is live until its last release and allocated as `(8, 8)`.
        unsafe {
            let elem = avocet_alloc(8, 8);
            let list = avocet_list_new(0);
            // A null element, one element twice, or words that are no pointers.
            for word in if heap {
                [elem as i64, 0, elem as i64]
            } else {
                [1, 0, 3]
            } {
                avocet_list_push(list, word);
            }
            if heap {
                avocet_dup(elem);
            }
            let words = |list: *mut u8| [0, 1, 2].map(|i| avocet_list_get(list, i));
            let expected = words(list);
            if pinned {
                crate::avocet_pin_enter(list);
            }
            let copy = avocet_list_copy(list);
            if heap {
                avocet_list_dup_elems(copy);
            }

            release_copied_list(list, elem_rc);
            assert_eq!(
                avocet_header_raw(elem),
                if heap { 1 } else { 0 },
                "only the copy owns the elements"
            );
            if pinned {
                assert_eq!(words(list), expected, "still readable");
                crate::avocet_pin_exit(list);
            }
            assert_eq!(words(copy), expected);
            assert!(avocet_list_drop(copy));
            if heap {
                assert!(!avocet_drop(elem, 8, 8));
            }
            assert!(avocet_drop(elem, 8, 8));
        }
        let report = audit.finish();
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(report.allocs, report.frees, "{report:?}");
    }

    #[test]
    fn a_copied_list_is_freed_once_when_its_other_owner_is_gone() {
        for heap in [false, true] {
            release_after_the_other_owner(heap, false);
            release_after_the_other_owner(heap, true);
        }
    }
}

#[cfg(test)]
mod c_string_tests {
    use super::*;

    #[test]
    fn heap_strings_are_nul_terminated_for_zero_cost_c_views() {
        // Reclaims the strings the assertions leave behind (LSAN in CI).
        let _heap = crate::alloc::JitAllocScope::enter();
        unsafe {
            let s = avocet_str_new(b"sqlite".as_ptr(), 6);
            let c = avocet_str_as_c_str(s);
            assert_eq!(std::ffi::CStr::from_ptr(c.cast()).to_bytes(), b"sqlite");
            let joined = avocet_str_concat(s, s);
            assert_eq!(
                std::ffi::CStr::from_ptr(avocet_str_as_c_str(joined).cast()).to_bytes(),
                b"sqlitesqlite"
            );
            assert_eq!(avocet_c_strlen(avocet_str_as_c_str(joined)), 12);
            let owned = avocet_str_from_c(c"3.45.1".as_ptr().cast());
            assert_eq!(avocet_str_bytes(owned), b"3.45.1");
            assert_eq!(avocet_str_len(avocet_str_from_c(ptr::null())), 0);
            assert!(avocet_str_drop(owned));
            assert!(avocet_str_drop(joined));
            assert!(avocet_str_drop(s));
        }
    }

    #[test]
    fn list_drop_with_drop_at_releases_nested_boxed_lists_and_respects_rc() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static DROPPED_ROWS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn drop_opt_box_list_slot(slot: *mut u8) {
            let row = unsafe { *slot.cast::<*mut u8>() };
            DROPPED_ROWS.fetch_add(1, Ordering::SeqCst);
            unsafe { avocet_list_drop_boxed(row, 16, None) };
        }

        DROPPED_ROWS.store(0, Ordering::SeqCst);
        let _heap = crate::alloc::JitAllocScope::enter();
        unsafe {
            // Null and empty lists are safe no-ops.
            avocet_list_drop_with_drop_at(ptr::null_mut(), drop_opt_box_list_slot);
            let empty = avocet_list_new(0);
            avocet_list_drop_with_drop_at(empty, drop_opt_box_list_slot);
            assert_eq!(DROPPED_ROWS.load(Ordering::SeqCst), 0);

            // Build `[[i64?]]` with two rows containing `Some(10)` / `none` / `Some(20)`.
            let row0 = avocet_list_new(2);
            avocet_list_push(row0, avocet_tagged_new1(1, 10) as i64);
            avocet_list_push(row0, 0);
            let row1 = avocet_list_new(1);
            avocet_list_push(row1, avocet_tagged_new1(1, 20) as i64);
            let outer = avocet_list_new(2);
            avocet_list_push(outer, row0 as i64);
            avocet_list_push(outer, row1 as i64);

            // Shared reference: first drop decrements RC without running callbacks.
            crate::alloc::avocet_dup(outer);
            avocet_list_drop_with_drop_at(outer, drop_opt_box_list_slot);
            assert_eq!(DROPPED_ROWS.load(Ordering::SeqCst), 0);

            // Final drop runs callback per element and drains deferred boxes cleanly.
            avocet_list_drop_with_drop_at(outer, drop_opt_box_list_slot);
            assert_eq!(DROPPED_ROWS.load(Ordering::SeqCst), 2);
            assert_eq!(crate::deferred::avocet_deferred_pending(), 0);
        }
    }
}
