//! Reference-counted map and closure payloads shared by native code generators.

use std::alloc::{Layout, alloc, dealloc};
use std::borrow::Borrow;
use std::collections::{HashMap, hash_map::Iter as HashMapIter};
use std::hash::{Hash, Hasher};
use std::mem::MaybeUninit;
use std::ptr::NonNull;

use crate::alloc::{alloc_typed, avocet_dup, drop_typed};
use crate::collections::{
    avocet_list_drop, avocet_list_drop_str, avocet_list_new_layout, avocet_list_push_bytes,
    avocet_str_bytes, avocet_str_drop, avocet_str_new,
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

/// Key representation accepted by the Map ABI. This is separate from `ValueKind`, which
/// describes legacy owned runtime payloads and is not part of the generic value descriptor ABI.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapKeyKind {
    Scalar = 0,
    String = 1,
}

pub type CloneIntoV1 = unsafe extern "C" fn(dst: *mut u8, src: *const u8) -> i32;
pub type DropAtV1 = unsafe extern "C" fn(slot: *mut u8);

/// Stable, type-neutral description of a stored value representation. The pointed-to descriptor
/// and callback code must outlive every map that uses them.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ValueDescriptorV1 {
    pub abi_version: u32,
    pub flags: u32,
    pub size: usize,
    pub align: usize,
    pub clone_into: Option<CloneIntoV1>,
    pub drop_at: Option<DropAtV1>,
}

impl ValueDescriptorV1 {
    pub const fn trivial(size: usize, align: usize) -> Self {
        Self {
            abi_version: 1,
            flags: 0,
            size,
            align,
            clone_into: None,
            drop_at: None,
        }
    }

    fn is_valid(&self) -> bool {
        self.abi_version == 1
            && self.flags == 0
            && self.align.is_power_of_two()
            && self.align != 0
            && (self.size != 0 || self.align == 1)
            && Layout::from_size_align(self.size.max(1), self.align).is_ok()
    }

    fn layout(&self) -> Layout {
        Layout::from_size_align(self.size.max(1), self.align)
            .expect("validated value descriptor layout")
    }
}

const MAP_OK: i32 = 0;
const MAP_INVALID: i32 = 1;
const MAP_ALLOC: i32 = 2;
const MAP_CLONE: i32 = 3;

#[repr(align(8))]
struct InlineBytes([MaybeUninit<u8>; 16]);

enum SlotStorage {
    ZeroSized,
    Inline(InlineBytes),
    Indirect { ptr: NonNull<u8>, layout: Layout },
}

struct StoredValue {
    storage: SlotStorage,
    descriptor: ValueDescriptorV1,
    initialized: bool,
}

impl StoredValue {
    fn uninitialized(descriptor: ValueDescriptorV1) -> Result<Self, i32> {
        let storage = if descriptor.size == 0 {
            SlotStorage::ZeroSized
        } else if descriptor.size <= 16 && descriptor.align <= 8 {
            SlotStorage::Inline(InlineBytes([MaybeUninit::uninit(); 16]))
        } else {
            let layout = descriptor.layout();
            let ptr = NonNull::new(unsafe { alloc(layout) }).ok_or(MAP_ALLOC)?;
            SlotStorage::Indirect { ptr, layout }
        };
        Ok(Self {
            storage,
            descriptor,
            initialized: false,
        })
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        match &mut self.storage {
            SlotStorage::ZeroSized => NonNull::<u8>::dangling().as_ptr(),
            SlotStorage::Inline(bytes) => bytes.0.as_mut_ptr().cast(),
            SlotStorage::Indirect { ptr, .. } => ptr.as_ptr(),
        }
    }

    fn as_ptr(&self) -> *const u8 {
        match &self.storage {
            SlotStorage::ZeroSized => NonNull::<u8>::dangling().as_ptr(),
            SlotStorage::Inline(bytes) => bytes.0.as_ptr().cast(),
            SlotStorage::Indirect { ptr, .. } => ptr.as_ptr(),
        }
    }

    /// Takes the initialized source representation without cloning it. On allocation failure the
    /// callee consumes and drops the source, matching the owned runtime ABI contract.
    unsafe fn move_from(descriptor: ValueDescriptorV1, source: *mut u8) -> Result<Self, i32> {
        let mut slot = match Self::uninitialized(descriptor) {
            Ok(slot) => slot,
            Err(status) => {
                if let Some(drop_at) = descriptor.drop_at {
                    unsafe { drop_at(source) };
                }
                return Err(status);
            }
        };
        if descriptor.size != 0 {
            unsafe { std::ptr::copy_nonoverlapping(source, slot.as_mut_ptr(), descriptor.size) };
        }
        slot.initialized = true;
        Ok(slot)
    }

    fn try_clone(&self) -> Result<Self, i32> {
        debug_assert!(self.initialized);
        let mut copy = Self::uninitialized(self.descriptor)?;
        let status = if let Some(clone_into) = self.descriptor.clone_into {
            unsafe { clone_into(copy.as_mut_ptr(), self.as_ptr()) }
        } else {
            if self.descriptor.size != 0 {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        self.as_ptr(),
                        copy.as_mut_ptr(),
                        self.descriptor.size,
                    )
                };
            }
            0
        };
        if status != 0 {
            return Err(MAP_CLONE);
        }
        copy.initialized = true;
        Ok(copy)
    }

    fn read_word(&self) -> u64 {
        debug_assert!(self.initialized && self.descriptor.size <= 8);
        let mut word = 0u64;
        if self.descriptor.size != 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    self.as_ptr(),
                    (&mut word as *mut u64).cast(),
                    self.descriptor.size,
                )
            };
        }
        word
    }
}

impl Drop for StoredValue {
    fn drop(&mut self) {
        if self.initialized {
            if let Some(drop_at) = self.descriptor.drop_at {
                unsafe { drop_at(self.as_mut_ptr()) };
            }
            self.initialized = false;
        }
        if let SlotStorage::Indirect { ptr, layout } = &self.storage {
            unsafe { dealloc(ptr.as_ptr(), *layout) };
        }
    }
}

#[repr(C)]
struct CaptureSlot {
    word: u64,
    kind: ValueKind,
}

impl Drop for CaptureSlot {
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
                ValueKind::Map => {
                    avocet_map_drop(ptr);
                }
                ValueKind::Closure => {
                    avocet_closure_drop(ptr);
                }
                ValueKind::PythonObject => {
                    crate::python::avocet_py_object_drop(ptr);
                }
                ValueKind::PythonError => {
                    crate::python::avocet_py_error_drop(ptr);
                }
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
enum Key {
    Scalar(u64),
    String(Box<[u8]>),
}

impl Hash for Key {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::Scalar(word) => word.hash(state),
            Self::String(bytes) => bytes.as_ref().hash(state),
        }
    }
}

impl Borrow<[u8]> for Key {
    fn borrow(&self) -> &[u8] {
        match self {
            Self::String(bytes) => bytes,
            Self::Scalar(_) => unreachable!("scalar map keys are never borrowed as byte slices"),
        }
    }
}

struct NativeMap {
    entries: HashMap<Key, StoredValue>,
    key_kind: MapKeyKind,
    value_descriptor: ValueDescriptorV1,
}

/// Opaque caller-owned storage for a borrowed map iterator. The fixed ABI size avoids allocating
/// an iterator object on the heap; the map must remain live and unmodified until `iter_end`.
pub const AVOCET_MAP_ITER_STATE_BYTES: usize = 64;

struct NativeMapIter {
    entries: HashMapIter<'static, Key, StoredValue>,
}

const _: () = assert!(std::mem::size_of::<NativeMapIter>() <= AVOCET_MAP_ITER_STATE_BYTES);

/// Returns the required size for stack storage passed to `avocet_map_iter_begin_v1`.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_map_iter_state_size_v1() -> u64 {
    AVOCET_MAP_ITER_STATE_BYTES as u64
}

/// Initializes a borrowed iterator in caller-owned storage. The caller keeps the map alive,
/// does not mutate it, and calls `avocet_map_iter_end_v1` exactly once after a successful begin.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_iter_begin_v1(map: *const u8, state: *mut u8) -> i32 {
    if map.is_null()
        || state.is_null()
        || (state as usize) % std::mem::align_of::<NativeMapIter>() != 0
    {
        return MAP_INVALID;
    }
    let native_map = unsafe { &*map.cast::<NativeMap>() };
    let entries = unsafe {
        std::mem::transmute::<
            HashMapIter<'_, Key, StoredValue>,
            HashMapIter<'static, Key, StoredValue>,
        >(native_map.entries.iter())
    };
    unsafe {
        state
            .cast::<NativeMapIter>()
            .write(NativeMapIter { entries })
    };
    MAP_OK
}

/// Returns the next borrowed key/value. String keys are represented as a borrowed byte slice;
/// scalar keys use `key_word`. `found` is zero at end and one when outputs were written.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_iter_next_v1(
    state: *mut u8,
    key_word: *mut u64,
    key_bytes: *mut *const u8,
    key_len: *mut u64,
    value: *mut *const u8,
    found: *mut u8,
) -> i32 {
    if state.is_null()
        || key_word.is_null()
        || key_bytes.is_null()
        || key_len.is_null()
        || value.is_null()
        || found.is_null()
        || (state as usize) % std::mem::align_of::<NativeMapIter>() != 0
    {
        return MAP_INVALID;
    }
    let iter = unsafe { &mut *state.cast::<NativeMapIter>() };
    if let Some((key, slot)) = iter.entries.next() {
        match key {
            Key::Scalar(word) => unsafe {
                key_word.write(*word);
                key_bytes.write(std::ptr::null());
                key_len.write(0);
            },
            Key::String(bytes) => unsafe {
                key_word.write(0);
                key_bytes.write(bytes.as_ptr());
                key_len.write(bytes.len() as u64);
            },
        }
        unsafe {
            value.write(slot.as_ptr());
            found.write(1);
        }
    } else {
        unsafe { found.write(0) };
    }
    MAP_OK
}

/// Ends a successfully initialized borrowed map iterator.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_iter_end_v1(state: *mut u8) {
    if !state.is_null() && (state as usize) % std::mem::align_of::<NativeMapIter>() == 0 {
        unsafe { std::ptr::drop_in_place(state.cast::<NativeMapIter>()) };
    }
}

/// Finds a value by a borrowed scalar word or string byte slice. It never clones the value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_lookup_borrowed_v1(
    map: *const u8,
    key_word: u64,
    key_bytes: *const u8,
    key_len: u64,
    value: *mut *const u8,
    found: *mut u8,
) -> i32 {
    if map.is_null() || value.is_null() || found.is_null() {
        return MAP_INVALID;
    }
    let map = unsafe { &*map.cast::<NativeMap>() };
    let entry = if map.key_kind == MapKeyKind::String {
        if key_bytes.is_null() && key_len != 0 {
            return MAP_INVALID;
        }
        let Ok(key_len) = usize::try_from(key_len) else {
            return MAP_INVALID;
        };
        let bytes = if key_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(key_bytes, key_len) }
        };
        map.entries.get(bytes)
    } else {
        map.entries.get(&Key::Scalar(key_word))
    };
    if let Some(slot) = entry {
        unsafe {
            value.write(slot.as_ptr());
            found.write(1);
        }
    } else {
        unsafe { found.write(0) };
    }
    MAP_OK
}

/// `map` must be a live native map with string keys, borrowed for the returned entries.
pub(crate) unsafe fn string_map_entries<'a>(
    map: *const u8,
) -> impl Iterator<Item = (&'a [u8], u64)> {
    let map = unsafe { &*map.cast::<NativeMap>() };
    map.entries.iter().map(|(key, slot)| match key {
        Key::String(key) => (key.as_ref(), slot.read_word()),
        Key::Scalar(_) => unreachable!("JSON object keys must be strings"),
    })
}

impl NativeMap {
    unsafe fn key(&self, word: u64) -> Key {
        if self.key_kind == MapKeyKind::String {
            Key::String(unsafe { avocet_str_bytes(word as *const u8) }.into())
        } else {
            Key::Scalar(word)
        }
    }

    unsafe fn owned_key(&self, word: u64) -> Result<Key, i32> {
        if self.key_kind == MapKeyKind::String {
            let bytes = unsafe { avocet_str_bytes(word as *const u8) };
            let mut owned = Vec::new();
            owned.try_reserve(bytes.len()).map_err(|_| MAP_ALLOC)?;
            owned.extend_from_slice(bytes);
            Ok(Key::String(owned.into_boxed_slice()))
        } else {
            Ok(Key::Scalar(word))
        }
    }
}

unsafe extern "C" fn clone_pointer(dst: *mut u8, src: *const u8) -> i32 {
    let value = unsafe { src.cast::<*mut u8>().read() };
    unsafe { avocet_dup(value) };
    unsafe { dst.cast::<*mut u8>().write(value) };
    MAP_OK
}

unsafe extern "C" fn drop_string(slot: *mut u8) {
    unsafe { avocet_str_drop(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_optional_string(slot: *mut u8) {
    unsafe { crate::collections::avocet_optional_str_drop(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_list(slot: *mut u8) {
    unsafe { avocet_list_drop(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_string_list(slot: *mut u8) {
    unsafe { avocet_list_drop_str(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_map(slot: *mut u8) {
    unsafe { avocet_map_drop(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_closure(slot: *mut u8) {
    unsafe { avocet_closure_drop(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_python_object(slot: *mut u8) {
    unsafe { crate::python::avocet_py_object_drop(slot.cast::<*mut u8>().read()) };
}

unsafe extern "C" fn drop_python_error(slot: *mut u8) {
    unsafe { crate::python::avocet_py_error_drop(slot.cast::<*mut u8>().read()) };
}

fn legacy_descriptor(kind: ValueKind) -> ValueDescriptorV1 {
    match kind {
        ValueKind::Scalar | ValueKind::Released => ValueDescriptorV1::trivial(8, 8),
        ValueKind::String => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_string),
            ..ValueDescriptorV1::trivial(8, 8)
        },
        ValueKind::List => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_list),
            ..ValueDescriptorV1::trivial(8, 8)
        },
        ValueKind::StringList => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_string_list),
            ..ValueDescriptorV1::trivial(8, 8)
        },
        ValueKind::Map => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_map),
            ..ValueDescriptorV1::trivial(8, 8)
        },
        ValueKind::Closure => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_closure),
            ..ValueDescriptorV1::trivial(8, 8)
        },
        ValueKind::PythonObject => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_python_object),
            ..ValueDescriptorV1::trivial(8, 8)
        },
        ValueKind::PythonError => ValueDescriptorV1 {
            clone_into: Some(clone_pointer),
            drop_at: Some(drop_python_error),
            ..ValueDescriptorV1::trivial(8, 8)
        },
    }
}

static DESC_SCALAR: ValueDescriptorV1 = ValueDescriptorV1::trivial(8, 8);
static DESC_RELEASED: ValueDescriptorV1 = ValueDescriptorV1::trivial(8, 8);
static DESC_STRING: ValueDescriptorV1 = ValueDescriptorV1 {
    clone_into: Some(clone_pointer),
    drop_at: Some(drop_string),
    ..ValueDescriptorV1::trivial(8, 8)
};
static DESC_OPTIONAL_STRING: ValueDescriptorV1 = ValueDescriptorV1 {
    clone_into: Some(clone_pointer),
    drop_at: Some(drop_optional_string),
    ..ValueDescriptorV1::trivial(8, 8)
};
static DESC_ID: ValueDescriptorV1 = ValueDescriptorV1::trivial(16, 8);
static DESC_LIST: ValueDescriptorV1 = ValueDescriptorV1 {
    clone_into: Some(clone_pointer),
    drop_at: Some(drop_list),
    ..ValueDescriptorV1::trivial(8, 8)
};
static DESC_STRING_LIST: ValueDescriptorV1 = ValueDescriptorV1 {
    clone_into: Some(clone_pointer),
    drop_at: Some(drop_string_list),
    ..ValueDescriptorV1::trivial(8, 8)
};
static DESC_MAP: ValueDescriptorV1 = ValueDescriptorV1 {
    clone_into: Some(clone_pointer),
    drop_at: Some(drop_map),
    ..ValueDescriptorV1::trivial(8, 8)
};
static DESC_CLOSURE: ValueDescriptorV1 = ValueDescriptorV1 {
    clone_into: Some(clone_pointer),
    drop_at: Some(drop_closure),
    ..ValueDescriptorV1::trivial(8, 8)
};
static DESC_PY_OBJECT: ValueDescriptorV1 = ValueDescriptorV1 {
    clone_into: Some(clone_pointer),
    drop_at: Some(drop_python_object),
    ..ValueDescriptorV1::trivial(8, 8)
};
static DESC_PY_ERROR: ValueDescriptorV1 = ValueDescriptorV1 {
    clone_into: Some(clone_pointer),
    drop_at: Some(drop_python_error),
    ..ValueDescriptorV1::trivial(8, 8)
};

fn legacy_descriptor_ref(kind: ValueKind) -> &'static ValueDescriptorV1 {
    match kind {
        ValueKind::Scalar => &DESC_SCALAR,
        ValueKind::String => &DESC_STRING,
        ValueKind::List => &DESC_LIST,
        ValueKind::StringList => &DESC_STRING_LIST,
        ValueKind::Map => &DESC_MAP,
        ValueKind::Closure => &DESC_CLOSURE,
        ValueKind::PythonObject => &DESC_PY_OBJECT,
        ValueKind::PythonError => &DESC_PY_ERROR,
        ValueKind::Released => &DESC_RELEASED,
    }
}

/// Returns a process-lifetime descriptor for one of the legacy one-word runtime kinds.
/// New compiler code should construct a concrete `ValueDescriptorV1` instead.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_value_descriptor_v1_for_legacy_kind(
    kind: u64,
) -> *const ValueDescriptorV1 {
    let Some(kind) = u32::try_from(kind).ok() else {
        return std::ptr::null();
    };
    match kind {
        x if x == ValueKind::Scalar as u32 => Some(ValueKind::Scalar),
        x if x == ValueKind::String as u32 => Some(ValueKind::String),
        x if x == ValueKind::List as u32 => Some(ValueKind::List),
        x if x == ValueKind::StringList as u32 => Some(ValueKind::StringList),
        x if x == ValueKind::Map as u32 => Some(ValueKind::Map),
        x if x == ValueKind::Closure as u32 => Some(ValueKind::Closure),
        x if x == ValueKind::PythonObject as u32 => Some(ValueKind::PythonObject),
        x if x == ValueKind::PythonError as u32 => Some(ValueKind::PythonError),
        x if x == ValueKind::Released as u32 => Some(ValueKind::Released),
        _ => None,
    }
    .map_or(std::ptr::null(), |kind| legacy_descriptor_ref(kind))
}

/// Returns the process-lifetime descriptor for the native `str?` representation.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_value_descriptor_v1_for_optional_str() -> *const ValueDescriptorV1 {
    &DESC_OPTIONAL_STRING
}

/// Returns the process-lifetime trivial descriptor for a two-word `Id<T>` value.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_value_descriptor_v1_for_id() -> *const ValueDescriptorV1 {
    &DESC_ID
}

fn parse_key_kind(kind: u32) -> Option<MapKeyKind> {
    match kind {
        x if x == MapKeyKind::Scalar as u32 => Some(MapKeyKind::Scalar),
        x if x == MapKeyKind::String as u32 => Some(MapKeyKind::String),
        _ => None,
    }
}

/// Legacy adapter used by JSON and existing native code until their call sites use `*_v1`.
#[unsafe(no_mangle)]
pub extern "C" fn avocet_map_new(key_kind: ValueKind, value_kind: ValueKind) -> *mut u8 {
    let key_kind = match key_kind {
        ValueKind::Scalar => MapKeyKind::Scalar,
        ValueKind::String => MapKeyKind::String,
        _ => return std::ptr::null_mut(),
    };
    unsafe { map_new(key_kind, legacy_descriptor(value_kind)) }
}

/// Legacy one-word owned insertion adapter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_insert(map: *mut u8, key: u64, value: u64) {
    let mut word = value;
    let status = unsafe { avocet_map_insert_owned_v1(map, key, (&mut word as *mut u64).cast()) };
    debug_assert_eq!(status, MAP_OK);
}

/// Legacy one-word lookup adapter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_get(map: *const u8, key: u64, out: *mut u64) -> i64 {
    if out.is_null() {
        return 0;
    }
    let descriptor = unsafe { &*map.cast::<NativeMap>() }.value_descriptor;
    if descriptor.size > 8 || descriptor.align > 8 {
        return 0;
    }
    let mut word = 0u64;
    let mut found = 0u8;
    let status =
        unsafe { avocet_map_get_owned_v1(map, key, (&mut word as *mut u64).cast(), &mut found) };
    if status == MAP_OK && found != 0 {
        unsafe { out.write(word) };
        1
    } else {
        0
    }
}

unsafe fn map_new(key_kind: MapKeyKind, descriptor: ValueDescriptorV1) -> *mut u8 {
    alloc_typed(NativeMap {
        entries: HashMap::new(),
        key_kind,
        value_descriptor: descriptor,
    })
    .as_ptr()
    .cast()
}

/// Creates a map using the common typed value descriptor ABI.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_new_v1(
    key_kind: u32,
    descriptor: *const ValueDescriptorV1,
    out_map: *mut *mut u8,
) -> i32 {
    if descriptor.is_null()
        || out_map.is_null()
        || (descriptor as usize) % std::mem::align_of::<ValueDescriptorV1>() != 0
        || (out_map as usize) % std::mem::align_of::<*mut u8>() != 0
    {
        return MAP_INVALID;
    }
    let Some(key_kind) = parse_key_kind(key_kind) else {
        return MAP_INVALID;
    };
    let descriptor = unsafe { *descriptor };
    if !descriptor.is_valid() {
        return MAP_INVALID;
    }
    let map = unsafe { map_new(key_kind, descriptor) };
    unsafe { out_map.write(map) };
    MAP_OK
}

/// `map` must be live. Consumes one key and value reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_insert_owned_v1(map: *mut u8, key: u64, value: *mut u8) -> i32 {
    let map = unsafe { &mut *map.cast::<NativeMap>() };
    if (value.is_null() && map.value_descriptor.size != 0)
        || (!value.is_null() && (value as usize) % map.value_descriptor.align != 0)
    {
        return MAP_INVALID;
    }
    let owned_key = CaptureSlot {
        word: key,
        kind: match map.key_kind {
            MapKeyKind::Scalar => ValueKind::Scalar,
            MapKeyKind::String => ValueKind::String,
        },
    };
    let incoming = match unsafe { StoredValue::move_from(map.value_descriptor, value) } {
        Ok(slot) => slot,
        Err(status) => return status,
    };
    let owned_key_value = match unsafe { map.owned_key(key) } {
        Ok(key) => key,
        Err(status) => {
            drop(incoming);
            drop(owned_key);
            return status;
        }
    };
    if map.entries.try_reserve(1).is_err() {
        drop(incoming);
        drop(owned_key);
        return MAP_ALLOC;
    }
    let old = map.entries.insert(owned_key_value, incoming);
    drop(old);
    drop(owned_key);
    MAP_OK
}

/// `map` and `key` must be live. On success writes one owned value to `out`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_get_owned_v1(
    map: *const u8,
    key: u64,
    out: *mut u8,
    found: *mut u8,
) -> i32 {
    let map = unsafe { &*map.cast::<NativeMap>() };
    if out.is_null() || found.is_null() || (out as usize) % map.value_descriptor.align != 0 {
        return MAP_INVALID;
    }
    if let Some(value) = map.entries.get(&unsafe { map.key(key) }) {
        let status = if let Some(clone_into) = map.value_descriptor.clone_into {
            unsafe { clone_into(out, value.as_ptr()) }
        } else {
            if map.value_descriptor.size != 0 {
                unsafe {
                    std::ptr::copy_nonoverlapping(value.as_ptr(), out, map.value_descriptor.size)
                };
            }
            0
        };
        if status != 0 {
            return MAP_CLONE;
        }
        unsafe { found.write(1) };
        MAP_OK
    } else {
        unsafe { found.write(0) };
        MAP_OK
    }
}

/// Removes a key and moves its initialized value to `out`. A missing key leaves `out` untouched.
/// The key is borrowed; the removed map entry's stored key is released by the callee.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_remove_owned_v1(
    map: *mut u8,
    key: u64,
    out: *mut u8,
    found: *mut u8,
) -> i32 {
    let map = unsafe { &mut *map.cast::<NativeMap>() };
    if out.is_null()
        || found.is_null()
        || (out as usize) % map.value_descriptor.align != 0
        || (map.value_descriptor.size != 0 && out.is_null())
    {
        return MAP_INVALID;
    }
    let lookup = unsafe { map.key(key) };
    if let Some(mut value) = map.entries.remove(&lookup) {
        if map.value_descriptor.size != 0 {
            unsafe {
                std::ptr::copy_nonoverlapping(value.as_ptr(), out, map.value_descriptor.size)
            };
        }
        value.initialized = false;
        unsafe { found.write(1) };
    } else {
        unsafe { found.write(0) };
    }
    MAP_OK
}

/// Tests key presence without cloning or borrowing a value beyond the call.
/// `map` and a string `key` must be live for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_contains_v1(map: *const u8, key: u64) -> i64 {
    let map = unsafe { &*map.cast::<NativeMap>() };
    i64::from(map.entries.contains_key(&unsafe { map.key(key) }))
}

/// Copies the map keys into a new list using the requested inline key stride. The returned list
/// owns each copied string key when `key_kind` is `String`; scalar keys are copied as bytes.
/// Map iteration order is intentionally unspecified.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_keys_v1(map: *const u8, key_stride: usize) -> *mut u8 {
    let map = unsafe { &*map.cast::<NativeMap>() };
    assert!(matches!(key_stride, 1 | 8), "invalid Map key stride");
    assert!(
        map.key_kind != MapKeyKind::String || key_stride == 8,
        "string Map keys require word-sized list elements"
    );
    let keys = avocet_list_new_layout(map.entries.len(), key_stride);
    for key in map.entries.keys() {
        match key {
            Key::Scalar(word) => unsafe {
                avocet_list_push_bytes(keys, (word as *const u64).cast(), key_stride)
            },
            Key::String(bytes) => {
                debug_assert_eq!(map.key_kind, MapKeyKind::String);
                let string = unsafe { avocet_str_new(bytes.as_ptr(), bytes.len()) };
                unsafe { avocet_list_push_bytes(keys, (&string as *const *mut u8).cast(), 8) };
            }
        }
    }
    keys
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_len(map: *const u8) -> i64 {
    unsafe { &*map.cast::<NativeMap>() }.entries.len() as i64
}

/// Releases a map reference using the v1 symbol family.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_drop_v1(map: *mut u8) {
    unsafe { avocet_map_drop(map) }
}

/// Makes an independent table and clones every initialized value through its descriptor.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_copy_v1(map: *const u8, out_copy: *mut *mut u8) -> i32 {
    if map.is_null()
        || out_copy.is_null()
        || (out_copy as usize) % std::mem::align_of::<*mut u8>() != 0
    {
        return MAP_INVALID;
    }
    let source = unsafe { &*map.cast::<NativeMap>() };
    let mut entries = HashMap::new();
    if entries.try_reserve(source.entries.len()).is_err() {
        return MAP_ALLOC;
    }
    for (key, value) in &source.entries {
        let copy = match value.try_clone() {
            Ok(copy) => copy,
            Err(status) => return status,
        };
        entries.insert(key.clone(), copy);
    }
    let copy = alloc_typed(NativeMap {
        entries,
        key_kind: source.key_kind,
        value_descriptor: source.value_descriptor,
    });
    unsafe { out_copy.write(copy.as_ptr().cast()) };
    MAP_OK
}

/// Consumes one map reference. A failed copy also consumes the input, as required by the owned
/// COW ABI; `out_map` remains untouched on failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn avocet_map_cow_owned_v1(owned_map: *mut u8, out_map: *mut *mut u8) -> i32 {
    if owned_map.is_null()
        || out_map.is_null()
        || (out_map as usize) % std::mem::align_of::<*mut u8>() != 0
    {
        return MAP_INVALID;
    }
    let header = unsafe { &*crate::alloc::header_ptr_const(owned_map) };
    if header.is_unique() {
        unsafe { out_map.write(owned_map) };
        return MAP_OK;
    }
    let mut copy = std::ptr::null_mut();
    let status = unsafe { avocet_map_copy_v1(owned_map, &mut copy) };
    unsafe { avocet_map_drop(owned_map) };
    if status == MAP_OK {
        unsafe { out_map.write(copy) };
    }
    status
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
    let mut copy = std::ptr::null_mut();
    let status = unsafe { avocet_map_copy_v1(map, &mut copy) };
    debug_assert_eq!(status, MAP_OK);
    copy
}

/// Releases one reference to a heap value of a type the runtime does not classify itself.
pub type ReleaseFn = unsafe extern "C" fn(value: *mut u8);

struct Closure {
    entry: usize,
    captures: Vec<CaptureSlot>,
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
        let slot = unsafe { slots.add(index * 2).cast::<CaptureSlot>().read() };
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
    let pinned = |slot: &&CaptureSlot| {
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

#[cfg(test)]
mod map_descriptor_tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static CLONES: AtomicUsize = AtomicUsize::new(0);
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    static CLONES_BEFORE_FAILURE: AtomicUsize = AtomicUsize::new(usize::MAX);
    static DROP_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn narrow_map_values_do_not_overwrite_bytes_outside_their_layout() {
        for (size, align, bytes) in [(1, 1, [0, 0, 0, 0]), (4, 4, 1.5f32.to_ne_bytes())] {
            let descriptor = ValueDescriptorV1::trivial(size, align);
            let mut map = std::ptr::null_mut();
            assert_eq!(
                unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
                MAP_OK
            );
            let mut input = u32::from_ne_bytes(bytes);
            assert_eq!(
                unsafe { avocet_map_insert_owned_v1(map, 7, (&mut input as *mut u32).cast()) },
                MAP_OK
            );
            let native = unsafe { &mut *map.cast::<NativeMap>() };
            let slot = native.entries.get_mut(&Key::Scalar(7)).unwrap();
            let SlotStorage::Inline(inline) = &mut slot.storage else {
                panic!("narrow value should use inline storage");
            };
            for byte in &mut inline.0[size..] {
                byte.write(0xA5);
            }
            assert_eq!(slot.read_word(), u64::from(input));
            let mut legacy_out = u64::MAX;
            assert_eq!(unsafe { avocet_map_get(map, 7, &mut legacy_out) }, 1);
            assert_eq!(legacy_out, u64::from(input));
            assert_eq!(unsafe { avocet_map_get(map, 8, &mut legacy_out) }, 0);
            assert_eq!(legacy_out, u64::from(input));
            for remove in [false, true] {
                let mut out = [0xA5A5A5A5u32; 2];
                let mut found = 0;
                let status = unsafe {
                    if remove {
                        avocet_map_remove_owned_v1(map, 7, out.as_mut_ptr().cast(), &mut found)
                    } else {
                        avocet_map_get_owned_v1(map, 7, out.as_mut_ptr().cast(), &mut found)
                    }
                };
                assert_eq!(status, MAP_OK);
                assert_eq!(found, 1);
                let actual = out[0].to_ne_bytes();
                assert_eq!(&actual[..size], &bytes[..size]);
                assert!(actual[size..].iter().all(|&byte| byte == 0xA5));
                assert_eq!(out[1], 0xA5A5A5A5);
            }
            unsafe { avocet_map_drop_v1(map) };
        }
    }

    #[test]
    fn id_descriptor_is_a_trivial_two_word_value() {
        let descriptor = avocet_value_descriptor_v1_for_id();
        assert!(!descriptor.is_null());
        let descriptor = unsafe { &*descriptor };
        assert_eq!(descriptor.abi_version, 1);
        assert_eq!((descriptor.size, descriptor.align), (16, 8));
        assert!(descriptor.clone_into.is_none());
        assert!(descriptor.drop_at.is_none());
    }

    #[test]
    fn borrowed_map_iteration_and_lookup_do_not_clone_values() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        DROPS.store(0, Ordering::SeqCst);
        CLONES_BEFORE_FAILURE.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            clone_into: Some(clone_failing_after_one),
            drop_at: Some(drop_word),
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
            MAP_OK
        );
        let mut input = 37u64;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 11, (&mut input as *mut u64).cast()) },
            MAP_OK
        );

        let mut value = std::ptr::null();
        let mut found = 0;
        assert_eq!(
            unsafe {
                avocet_map_lookup_borrowed_v1(map, 11, std::ptr::null(), 0, &mut value, &mut found)
            },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(unsafe { value.cast::<u64>().read() }, 37);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);

        let mut state = [0u64; 8];
        assert_eq!(
            unsafe { avocet_map_iter_begin_v1(map, state.as_mut_ptr().cast()) },
            MAP_OK
        );
        let mut key_word = 0;
        let mut key_bytes = std::ptr::null();
        let mut key_len = 0;
        let mut iter_value = std::ptr::null();
        found = 0;
        assert_eq!(
            unsafe {
                avocet_map_iter_next_v1(
                    state.as_mut_ptr().cast(),
                    &mut key_word,
                    &mut key_bytes,
                    &mut key_len,
                    &mut iter_value,
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(key_word, 11);
        assert_eq!(iter_value, value);
        found = 1;
        assert_eq!(
            unsafe {
                avocet_map_iter_next_v1(
                    state.as_mut_ptr().cast(),
                    &mut key_word,
                    &mut key_bytes,
                    &mut key_len,
                    &mut iter_value,
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!(found, 0);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);
        unsafe {
            avocet_map_iter_end_v1(state.as_mut_ptr().cast());
            avocet_map_drop_v1(map);
        }
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);

        let scalar_descriptor = ValueDescriptorV1::trivial(8, 8);
        let mut string_map = std::ptr::null_mut();
        assert_eq!(
            unsafe {
                avocet_map_new_v1(
                    MapKeyKind::String as u32,
                    &scalar_descriptor,
                    &mut string_map,
                )
            },
            MAP_OK
        );
        let key = unsafe { avocet_str_new(b"borrowed-key".as_ptr(), 12) };
        let mut string_value = 91u64;
        assert_eq!(
            unsafe {
                avocet_map_insert_owned_v1(
                    string_map,
                    key as u64,
                    (&mut string_value as *mut u64).cast(),
                )
            },
            MAP_OK
        );
        let borrowed_key = b"borrowed-key";
        assert_eq!(
            unsafe {
                avocet_map_lookup_borrowed_v1(
                    string_map,
                    0,
                    borrowed_key.as_ptr(),
                    borrowed_key.len() as u64,
                    &mut value,
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(unsafe { value.cast::<u64>().read() }, 91);
        unsafe { avocet_map_drop_v1(string_map) };
        assert_eq!(CLONES_BEFORE_FAILURE.load(Ordering::SeqCst), 0);
    }

    unsafe extern "C" fn clone_failing_after_one(dst: *mut u8, src: *const u8) -> i32 {
        let prior = CLONES_BEFORE_FAILURE.fetch_sub(1, Ordering::SeqCst);
        if prior == 0 {
            return MAP_CLONE;
        }
        unsafe { std::ptr::copy_nonoverlapping(src, dst, 8) };
        MAP_OK
    }

    unsafe extern "C" fn drop_word(_slot: *mut u8) {
        DROPS.fetch_add(1, Ordering::SeqCst);
    }

    unsafe extern "C" fn clone_16(dst: *mut u8, src: *const u8) -> i32 {
        CLONES.fetch_add(1, Ordering::SeqCst);
        unsafe { std::ptr::copy_nonoverlapping(src, dst, 16) };
        MAP_OK
    }

    unsafe extern "C" fn drop_16(_slot: *mut u8) {
        DROPS.fetch_add(1, Ordering::SeqCst);
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Pair([u64; 2]);

    #[test]
    fn v1_moves_clones_and_drops_a_two_word_value() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        crate::alloc::reset_alloc_stats();
        CLONES.store(0, Ordering::SeqCst);
        DROPS.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            clone_into: Some(clone_16),
            drop_at: Some(drop_16),
            ..ValueDescriptorV1::trivial(16, 8)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
            MAP_OK
        );
        assert_eq!(crate::alloc::alloc_stats().alloc_count, 1);
        let mut source = Pair([11, 29]);
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 4, (&mut source as *mut Pair).cast()) },
            MAP_OK
        );
        assert_eq!(crate::alloc::alloc_stats().alloc_count, 1);
        assert_eq!(CLONES.load(Ordering::SeqCst), 0);
        assert_eq!(unsafe { avocet_map_contains_v1(map, 4) }, 1);
        assert_eq!(unsafe { avocet_map_contains_v1(map, 5) }, 0);
        assert_eq!(CLONES.load(Ordering::SeqCst), 0);

        let mut out = Pair([0, 0]);
        let mut found = 0;
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(map, 4, (&mut out as *mut Pair).cast(), &mut found) },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(out, Pair([11, 29]));
        assert_eq!(crate::alloc::alloc_stats().alloc_count, 1);
        assert_eq!(CLONES.load(Ordering::SeqCst), 1);
        let native = unsafe { &*map.cast::<NativeMap>() };
        assert!(matches!(
            &native.entries.get(&Key::Scalar(4)).unwrap().storage,
            SlotStorage::Inline(_)
        ));

        let mut copied = std::ptr::null_mut();
        assert_eq!(unsafe { avocet_map_copy_v1(map, &mut copied) }, MAP_OK);
        assert_eq!(crate::alloc::alloc_stats().alloc_count, 2);
        assert_eq!(CLONES.load(Ordering::SeqCst), 2);
        let mut removed = Pair([0, 0]);
        let mut removed_found = 0;
        assert_eq!(
            unsafe {
                avocet_map_remove_owned_v1(
                    map,
                    4,
                    (&mut removed as *mut Pair).cast(),
                    &mut removed_found,
                )
            },
            MAP_OK
        );
        assert_eq!(removed_found, 1);
        assert_eq!(removed, Pair([11, 29]));
        assert_eq!(crate::alloc::alloc_stats().alloc_count, 2);
        assert_eq!(CLONES.load(Ordering::SeqCst), 2);
        unsafe { drop_16((&mut out as *mut Pair).cast()) };
        unsafe { drop_16((&mut removed as *mut Pair).cast()) };
        unsafe { avocet_map_drop_v1(map) };
        unsafe { avocet_map_drop_v1(copied) };
        assert_eq!(CLONES.load(Ordering::SeqCst), 2);
        assert_eq!(DROPS.load(Ordering::SeqCst), 3);
        let stats = crate::alloc::alloc_stats();
        assert_eq!((stats.alloc_count, stats.free_count), (2, 2));
        assert_eq!((stats.live_objects, stats.live_bytes), (0, 0));
    }

    #[repr(align(16))]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Large([u8; 32]);

    #[test]
    fn v1_stores_large_aligned_and_zero_sized_values() {
        let scalar_desc = ValueDescriptorV1::trivial(8, 8);
        let mut scalar_map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &scalar_desc, &mut scalar_map) },
            MAP_OK
        );
        let mut scalar = 44u64;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(scalar_map, 0, (&mut scalar as *mut u64).cast(),) },
            MAP_OK
        );
        let native = unsafe { &*scalar_map.cast::<NativeMap>() };
        assert!(matches!(
            &native.entries.get(&Key::Scalar(0)).unwrap().storage,
            SlotStorage::Inline(_)
        ));
        unsafe { avocet_map_drop_v1(scalar_map) };

        let large_desc = ValueDescriptorV1::trivial(32, 16);
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &large_desc, &mut map) },
            MAP_OK
        );
        let mut source = Large([0x5a; 32]);
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 1, (&mut source as *mut Large).cast()) },
            MAP_OK
        );
        let mut out = Large([0; 32]);
        let mut found = 0;
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(map, 1, (&mut out as *mut Large).cast(), &mut found) },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(out, Large([0x5a; 32]));
        let native = unsafe { &*map.cast::<NativeMap>() };
        assert!(matches!(
            &native.entries.get(&Key::Scalar(1)).unwrap().storage,
            SlotStorage::Indirect { .. }
        ));
        unsafe { avocet_map_drop_v1(map) };

        let unit_desc = ValueDescriptorV1::trivial(0, 1);
        let mut unit_map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &unit_desc, &mut unit_map) },
            MAP_OK
        );
        let mut unit = 0u8;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(unit_map, 8, &mut unit) },
            MAP_OK
        );
        let mut found = 0;
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(unit_map, 8, &mut unit, &mut found) },
            MAP_OK
        );
        assert_eq!(found, 1);
        let native = unsafe { &*unit_map.cast::<NativeMap>() };
        assert!(matches!(
            &native.entries.get(&Key::Scalar(8)).unwrap().storage,
            SlotStorage::ZeroSized
        ));
        found = 9;
        assert_eq!(
            unsafe { avocet_map_get_owned_v1(unit_map, 9, &mut unit, &mut found) },
            MAP_OK
        );
        assert_eq!(found, 0);
        unsafe { avocet_map_drop_v1(unit_map) };
    }

    #[test]
    fn v1_rejects_invalid_descriptor_before_initializing_output() {
        let invalid = ValueDescriptorV1 {
            flags: 1,
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let mut map = std::ptr::dangling_mut::<u8>();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &invalid, &mut map) },
            MAP_INVALID
        );
        assert_eq!(map, std::ptr::dangling_mut::<u8>());
        let unsupported = ValueDescriptorV1 {
            abi_version: 2,
            ..ValueDescriptorV1::trivial(8, 8)
        };
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &unsupported, &mut map) },
            MAP_INVALID
        );
        assert_eq!(map, std::ptr::dangling_mut::<u8>());
    }

    #[test]
    fn v1_replaces_equal_string_keys_from_distinct_allocations() {
        let descriptor = ValueDescriptorV1::trivial(8, 8);
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::String as u32, &descriptor, &mut map) },
            MAP_OK
        );
        let text = b"same-key";
        let first = unsafe { crate::collections::avocet_str_new(text.as_ptr(), text.len()) };
        let second = unsafe { crate::collections::avocet_str_new(text.as_ptr(), text.len()) };
        assert_ne!(first, second);
        let mut first_value = 10u64;
        let mut second_value = 20u64;
        assert_eq!(
            unsafe {
                avocet_map_insert_owned_v1(map, first as u64, (&mut first_value as *mut u64).cast())
            },
            MAP_OK
        );
        assert_eq!(
            unsafe {
                avocet_map_insert_owned_v1(
                    map,
                    second as u64,
                    (&mut second_value as *mut u64).cast(),
                )
            },
            MAP_OK
        );
        assert_eq!(unsafe { avocet_map_len(map) }, 1);
        let lookup = unsafe { crate::collections::avocet_str_new(text.as_ptr(), text.len()) };
        let mut out = 0u64;
        let mut found = 0;
        assert_eq!(
            unsafe {
                avocet_map_get_owned_v1(
                    map,
                    lookup as u64,
                    (&mut out as *mut u64).cast(),
                    &mut found,
                )
            },
            MAP_OK
        );
        assert_eq!((found, out), (1, 20));
        unsafe { crate::collections::avocet_str_drop(lookup) };
        unsafe { avocet_map_drop_v1(map) };
    }

    #[test]
    fn v1_clones_nested_maps_through_the_value_descriptor() {
        let scalar = ValueDescriptorV1::trivial(8, 8);
        let mut inner = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &scalar, &mut inner) },
            MAP_OK
        );
        let mut word = 73u64;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(inner, 1, (&mut word as *mut u64).cast()) },
            MAP_OK
        );

        let nested = legacy_descriptor(ValueKind::Map);
        let mut outer = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &nested, &mut outer) },
            MAP_OK
        );
        let mut inner_word = inner;
        assert_eq!(
            unsafe {
                avocet_map_insert_owned_v1(outer, 2, (&mut inner_word as *mut *mut u8).cast())
            },
            MAP_OK
        );
        let mut copied = std::ptr::null_mut();
        assert_eq!(unsafe { avocet_map_copy_v1(outer, &mut copied) }, MAP_OK);

        let mut out = std::ptr::null_mut();
        let mut found = 0;
        assert_eq!(
            unsafe {
                avocet_map_get_owned_v1(copied, 2, (&mut out as *mut *mut u8).cast(), &mut found)
            },
            MAP_OK
        );
        assert_eq!(found, 1);
        assert_eq!(out, inner);
        assert_eq!(unsafe { avocet_map_len(out) }, 1);
        unsafe {
            avocet_map_drop_v1(out);
            avocet_map_drop_v1(outer);
            avocet_map_drop_v1(copied);
        }
    }

    #[test]
    fn v1_cleans_partial_map_copy_after_clone_failure() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        DROPS.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            clone_into: Some(clone_failing_after_one),
            drop_at: Some(drop_word),
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
            MAP_OK
        );
        let mut first = 1u64;
        let mut second = 2u64;
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 1, (&mut first as *mut u64).cast()) },
            MAP_OK
        );
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(map, 2, (&mut second as *mut u64).cast()) },
            MAP_OK
        );

        CLONES_BEFORE_FAILURE.store(1, Ordering::SeqCst);
        let mut copy = std::ptr::dangling_mut::<u8>();
        assert_eq!(unsafe { avocet_map_copy_v1(map, &mut copy) }, MAP_CLONE);
        assert_eq!(copy, std::ptr::dangling_mut::<u8>());
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);
        unsafe { avocet_map_drop_v1(map) };
        assert_eq!(DROPS.load(Ordering::SeqCst), 3);
        CLONES_BEFORE_FAILURE.store(usize::MAX, Ordering::SeqCst);
    }

    #[test]
    fn v1_rehash_moves_values_without_double_drop() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        DROPS.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            drop_at: Some(drop_word),
            ..ValueDescriptorV1::trivial(8, 8)
        };
        let mut map = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut map) },
            MAP_OK
        );
        for key in 0..512u64 {
            let mut value = key;
            assert_eq!(
                unsafe { avocet_map_insert_owned_v1(map, key, (&mut value as *mut u64).cast()) },
                MAP_OK
            );
        }
        assert_eq!(unsafe { avocet_map_len(map) }, 512);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);
        unsafe { avocet_map_drop_v1(map) };
        assert_eq!(DROPS.load(Ordering::SeqCst), 512);
    }

    #[test]
    fn v1_cow_consumes_the_owned_reference_and_preserves_the_shared_map() {
        let _guard = DROP_TEST_LOCK.lock().unwrap();
        CLONES.store(0, Ordering::SeqCst);
        DROPS.store(0, Ordering::SeqCst);
        let descriptor = ValueDescriptorV1 {
            clone_into: Some(clone_16),
            drop_at: Some(drop_16),
            ..ValueDescriptorV1::trivial(16, 8)
        };
        let mut original = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_new_v1(MapKeyKind::Scalar as u32, &descriptor, &mut original) },
            MAP_OK
        );
        let mut value = [91u64, 17];
        assert_eq!(
            unsafe { avocet_map_insert_owned_v1(original, 7, value.as_mut_ptr().cast()) },
            MAP_OK
        );
        let original_header = unsafe { &*crate::alloc::header_ptr_const(original) };
        assert_eq!(original_header.ref_count(), 0);
        unsafe { avocet_dup(original) };
        assert_eq!(original_header.ref_count(), 1);
        assert_eq!(CLONES.load(Ordering::SeqCst), 0);
        let shared = original;
        let mut unique = std::ptr::null_mut();
        assert_eq!(
            unsafe { avocet_map_cow_owned_v1(original, &mut unique) },
            MAP_OK
        );
        assert_ne!(unique, shared);
        assert_eq!(original_header.ref_count(), 0);
        assert_eq!(
            unsafe { &*crate::alloc::header_ptr_const(unique) }.ref_count(),
            0
        );
        assert_eq!(CLONES.load(Ordering::SeqCst), 1);
        assert_eq!(unsafe { avocet_map_len(unique) }, 1);
        assert_eq!(unsafe { avocet_map_len(shared) }, 1);
        unsafe {
            avocet_map_drop_v1(unique);
            avocet_map_drop_v1(shared);
        }
        assert_eq!(CLONES.load(Ordering::SeqCst), 1);
        assert_eq!(DROPS.load(Ordering::SeqCst), 2);
    }
}
