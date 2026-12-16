//! Reference-counted map and closure payloads shared by native code generators.

use std::collections::HashMap;
use std::ptr::NonNull;

use crate::alloc::{alloc_typed, avocet_dup, drop_typed};
use crate::collections::{
    avocet_list_drop, avocet_list_drop_str, avocet_str_bytes, avocet_str_drop,
};

#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueKind {
    Scalar = 0,
    String = 1,
    List = 2,
    StringList = 3,
    Map = 4,
    Closure = 5,
    PythonObject = 6,
    PythonError = 7,
    /// A heap value the code generator releases with a typed function: a closure capture
    /// registered through [`avocet_closure_set_release`]. The slot itself does nothing.
    Released = 8,
}

#[repr(C)]
struct Slot {
    word: u64,
    kind: ValueKind,
}

impl Slot {
    fn duplicate(&self) -> Self {
        if self.kind != ValueKind::Scalar {
            unsafe { avocet_dup(self.word as *mut u8) };
        }
        Self {
            word: self.word,
            kind: self.kind,
        }
    }

    fn into_word(self) -> u64 {
        let word = self.word;
        std::mem::forget(self);
        word
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let ptr = self.word as *mut u8;
        unsafe {
            match self.kind {
                ValueKind::Scalar | ValueKind::Released => {}
                ValueKind::String => {
                    avocet_str_drop(ptr);
                }
                ValueKind::List => {
                    avocet_list_drop(ptr);
                }
                ValueKind::StringList => {
                    avocet_list_drop_str(ptr);
                }
                ValueKind::Map => avocet_map_drop(ptr),
                ValueKind::Closure => avocet_closure_drop(ptr),
                ValueKind::PythonObject => crate::python::avocet_py_object_drop(ptr),
                ValueKind::PythonError => crate::python::avocet_py_error_drop(ptr),
            }
        }
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
enum Key {
    Scalar(u64),
    String(Box<[u8]>),
}

struct NativeMap {
    entries: HashMap<Key, Slot>,
    key_kind: ValueKind,
    value_kind: ValueKind,
}

/// `map` must be a live native map with string keys, borrowed for the returned entries.
pub(crate) unsafe fn string_map_entries<'a>(
    map: *const u8,
) -> impl Iterator<Item = (&'a [u8], u64)> {
    let map = unsafe { &*map.cast::<NativeMap>() };
    map.entries.iter().map(|(key, slot)| match key {
        Key::String(key) => (key.as_ref(), slot.word),
        Key::Scalar(_) => unreachable!("JSON object keys must be strings"),
    })
}

impl NativeMap {
    unsafe fn key(&self, word: u64) -> Key {
        if self.key_kind == ValueKind::String {
            Key::String(unsafe { avocet_str_bytes(word as *const u8) }.into())
        } else {
            Key::Scalar(word)
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn avocet_map_new(key_kind: ValueKind, value_kind: ValueKind) -> *mut u8 {
    alloc_typed(NativeMap {
        entries: HashMap::new(),
        key_kind,
        value_kind,
    })
    .as_ptr()
    .cast()
}

/// `map` must be live. Consumes one key and value reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_insert(map: *mut u8, key: u64, value: u64) {
    let map = unsafe { &mut *map.cast::<NativeMap>() };
    let owned_key = Slot {
        word: key,
        kind: map.key_kind,
    };
    map.entries.insert(
        unsafe { map.key(key) },
        Slot {
            word: value,
            kind: map.value_kind,
        },
    );
    drop(owned_key);
}

/// `map` and `key` must be live. On success writes one owned value to `out`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_get(map: *const u8, key: u64, out: *mut u64) -> i64 {
    let map = unsafe { &*map.cast::<NativeMap>() };
    if let Some(value) = map.entries.get(&unsafe { map.key(key) }) {
        unsafe { out.write(value.duplicate().into_word()) };
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_len(map: *const u8) -> i64 {
    unsafe { &*map.cast::<NativeMap>() }.entries.len() as i64
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_drop(map: *mut u8) {
    if let Some(map) = NonNull::new(map.cast::<NativeMap>()) {
        unsafe { drop_typed(map) };
    }
}

/// MVS copy-on-write of a map for the LLVM IR of the MLIR pipeline (Week 97): `map` itself if
/// it is unique, otherwise a copy ([`avocet_map_copy`]) after releasing the caller's reference
/// to the original, which keeps its other owners.
///
/// # Safety
/// `map` must be null or a live map.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_cow_map(map: *mut u8) -> *mut u8 {
    if map.is_null() {
        return map;
    }
    let hdr = unsafe { &*crate::alloc::header_ptr_const(map) };
    if hdr.is_unique() {
        return map;
    }
    let copy = unsafe { avocet_map_copy(map) };
    let _ = hdr.drop_ref();
    copy
}

/// Makes an independent map, retaining one reference to each value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_copy(map: *const u8) -> *mut u8 {
    let map = unsafe { &*map.cast::<NativeMap>() };
    let entries = map
        .entries
        .iter()
        .map(|(key, value)| (key.clone(), value.duplicate()))
        .collect();
    alloc_typed(NativeMap {
        entries,
        key_kind: map.key_kind,
        value_kind: map.value_kind,
    })
    .as_ptr()
    .cast()
}

/// Releases one reference to a heap value of a type the runtime does not classify itself.
pub type ReleaseFn = unsafe extern "C" fn(value: *mut u8);

struct Closure {
    entry: usize,
    captures: Vec<Slot>,
    /// The release functions of the `Released` captures, by capture index.
    releases: Vec<(usize, ReleaseFn)>,
}

impl Drop for Closure {
    fn drop(&mut self) {
        for &(index, release) in &self.releases {
            unsafe { release(self.captures[index].word as *mut u8) };
        }
    }
}

/// Takes ownership of each capture word from the initialized `(word, kind)` array.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_closure_new(
    entry: usize,
    slots: *const u64,
    count: usize,
) -> *mut u8 {
    let mut captures = Vec::with_capacity(count);
    for index in 0..count {
        let slot = unsafe { slots.add(index * 2).cast::<Slot>().read() };
        captures.push(slot);
    }
    alloc_typed(Closure {
        entry,
        captures,
        releases: Vec::new(),
    })
    .as_ptr()
    .cast()
}

/// Makes `release` release capture `index` of the new closure `closure` when it is freed. The
/// capture must have been stored with [`ValueKind::Released`].
///
/// # Safety
/// `closure` must come from [`avocet_closure_new`] and not be shared yet; `release` must
/// release a value of the capture's type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_closure_set_release(
    closure: *mut u8,
    index: usize,
    release: ReleaseFn,
) {
    let closure = unsafe { &mut *closure.cast::<Closure>() };
    debug_assert_eq!(closure.captures[index].kind, ValueKind::Released);
    closure.releases.push((index, release));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_closure_entry(closure: *const u8) -> usize {
    unsafe { &*closure.cast::<Closure>() }.entry
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_closure_capture(closure: *const u8, index: usize) -> u64 {
    unsafe { &*closure.cast::<Closure>() }.captures[index].word
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_closure_drop(closure: *mut u8) {
    if let Some(closure) = NonNull::new(closure.cast::<Closure>()) {
        unsafe { drop_typed(closure) };
    }
}

/// Pins (`enter`) or unpins the strings and lists `closure` captured, for the duration of a
/// synchronous C callback (RFC-0004 rule 1).
///
/// # Safety
/// `closure` must be a live closure from [`avocet_closure_new`].
pub(crate) unsafe fn pin_closure_captures(closure: *const u8, enter: bool) {
    let captures = &unsafe { &*closure.cast::<Closure>() }.captures;
    let pinned = |slot: &&Slot| {
        matches!(
            slot.kind,
            ValueKind::String | ValueKind::List | ValueKind::StringList
        )
    };
    if enter {
        for slot in captures.iter().filter(pinned) {
            unsafe { crate::pin::avocet_pin_enter(slot.word as *mut u8) };
        }
    } else {
        for slot in captures.iter().rev().filter(pinned) {
            unsafe { crate::pin::avocet_pin_exit(slot.word as *mut u8) };
        }
    }
}
