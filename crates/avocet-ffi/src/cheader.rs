//! Dependency-free C header projector for `use c "header.h"` (RFC-0004 §2).
//!
//! The scanner understands the subset of C that public library headers use for their API
//! surface:
//!
//! - function prototypes (`const`, pointers, arrays, variadic `...`, function-pointer params),
//! - `typedef` chains (`typedef long long sqlite_int64; typedef sqlite_int64 sqlite3_int64;`),
//! - `c_layout` struct bodies with C ABI field offsets, size and alignment per [`CTarget`],
//! - object-like `#define NAME <integer constant expression>` macros (`SQLITE_ROW`,
//!   `SQLITE_IOERR_READ (SQLITE_IOERR | (1<<8))`),
//! - `extern "C" { ... }` guards and ALL-CAPS export / calling-convention macros
//!   (`SQLITE_API`, `SQLITE_APICALL`, `ZEXPORT`), which carry no type information.
//!
//! Conditional compilation is evaluated with target predefined macros. An indeterminate
//! condition is accepted only when every candidate branch has the same observable scan result.
//! Anything the declaration projector cannot classify becomes [`CType::Unknown`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::{fs, io};

use serde::{Deserialize, Serialize};

/// Projected C type of a parameter, return value, typedef or struct field.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CType {
    Void,
    Bool,
    /// `char` family; `signed: None` for plain `char` (C-string byte).
    Char {
        signed: Option<bool>,
    },
    Int {
        bits: u8,
        signed: bool,
    },
    Float,
    Double,
    /// `struct X`, `enum X`, or a typedef name such as `sqlite3` or `FILE`.
    Named(String),
    Ptr {
        pointee: Box<CType>,
        is_const: bool,
    },
    /// Fixed-size inline array (struct fields only; parameters decay to pointers).
    Array {
        elem: Box<CType>,
        len: u64,
    },
    /// A pointer to a C function (`R (*)(P...)`), as a parameter type or typedef (FFI-7).
    Fn(Box<CFnPtr>),
    /// Function pointer struct members, unions, or anything the scanner cannot classify.
    Unknown(String),
}

/// The signature behind a C function pointer type. `user_data` and `context` are unset in a
/// scanned header; the HIR fills them in the prototypes the program calls, once it has decided
/// which callback parameter receives the user data and which parameter of the called function
/// passes it (see [`CFnSig::callbacks`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CFnPtr {
    pub params: Vec<CType>,
    pub ret: CType,
    pub variadic: bool,
    /// The callback parameter that receives the user data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_data: Option<u32>,
    /// The parameter of the called C function that passes the user data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
}

impl CFnPtr {
    /// Renders the pointer type in C syntax, e.g. `int32_t (*)(void*, int32_t)`.
    pub fn to_c_string(&self) -> String {
        let mut params: Vec<String> = self.params.iter().map(CType::to_c_string).collect();
        if self.variadic {
            params.push("...".to_string());
        }
        if params.is_empty() {
            params.push("void".to_string());
        }
        format!("{} (*)({})", self.ret.to_c_string(), params.join(", "))
    }
}

impl CType {
    /// Returns `true` for any pointer type (`T*`, `T**`, ...).
    pub fn is_pointer(&self) -> bool {
        matches!(self, Self::Ptr { .. })
    }

    /// FFI-5: the C scalar element of a pointer parameter that takes an Avocet list without
    /// copying, and whether C may write through it (`T *` projects as `mut [T]`, `const T *` as
    /// `[T]`). Plain `char *` stays a C string pointer and `void *` an untyped pointer.
    pub fn list_param(&self) -> Option<(&CType, bool)> {
        let Self::Ptr { pointee, is_const } = self else {
            return None;
        };
        matches!(
            pointee.as_ref(),
            Self::Bool
                | Self::Char { signed: Some(_) }
                | Self::Int { .. }
                | Self::Float
                | Self::Double
        )
        .then_some((pointee.as_ref(), !is_const))
    }

    /// Returns `true` for pointer-sized values passed in an integer register: data pointers
    /// and function pointers.
    pub fn is_pointer_like(&self) -> bool {
        matches!(self, Self::Ptr { .. } | Self::Fn(_))
            || matches!(self, Self::Unknown(k) if k == "fn_ptr")
    }

    /// Returns `true` for `void *` (`const` or not): the C type of callback user data.
    pub fn is_void_ptr(&self) -> bool {
        matches!(self, Self::Ptr { pointee, .. } if **pointee == Self::Void)
    }

    /// Renders the type back in C syntax (used by MCP / diagnostics context symbols).
    pub fn to_c_string(&self) -> String {
        match self {
            Self::Void => "void".to_string(),
            Self::Bool => "bool".to_string(),
            Self::Char { signed: None } => "char".to_string(),
            Self::Char { signed: Some(true) } => "signed char".to_string(),
            Self::Char {
                signed: Some(false),
            } => "unsigned char".to_string(),
            Self::Int { bits, signed } => {
                format!("{}int{bits}_t", if *signed { "" } else { "u" })
            }
            Self::Float => "float".to_string(),
            Self::Double => "double".to_string(),
            Self::Named(n) => n.clone(),
            Self::Ptr { pointee, is_const } => {
                if *is_const {
                    format!("const {}*", pointee.to_c_string())
                } else {
                    format!("{}*", pointee.to_c_string())
                }
            }
            Self::Array { elem, len } => format!("{}[{len}]", elem.to_c_string()),
            Self::Fn(f) => f.to_c_string(),
            Self::Unknown(raw) => raw.clone(),
        }
    }
}

/// C data model of the compilation target (`long` and pointer widths).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CTarget {
    pub pointer_bits: u8,
    pub long_bits: u8,
}

impl CTarget {
    /// LP64 (Linux/macOS/BSD 64-bit).
    pub const LP64: Self = Self {
        pointer_bits: 64,
        long_bits: 64,
    };
    /// LLP64 (64-bit Windows: `long` stays 32-bit).
    pub const LLP64: Self = Self {
        pointer_bits: 64,
        long_bits: 32,
    };
    /// ILP32 (`wasm32`, 32-bit ARM/x86).
    pub const ILP32: Self = Self {
        pointer_bits: 32,
        long_bits: 32,
    };

    /// Data model of the machine running the compiler.
    pub fn host() -> Self {
        if cfg!(target_pointer_width = "32") {
            Self::ILP32
        } else if cfg!(windows) {
            Self::LLP64
        } else {
            Self::LP64
        }
    }

    /// Data model of an LLVM / Cranelift target triple (`x86_64-pc-windows-msvc`,
    /// `aarch64-unknown-linux-gnu`, `wasm32-wasip2`, ...).
    pub fn from_triple(triple: &str) -> Self {
        let arch = triple.split('-').next().unwrap_or("");
        let is_32 = matches!(
            arch,
            "wasm32" | "i386" | "i586" | "i686" | "x86" | "arm" | "armv7" | "thumbv7em" | "riscv32"
        ) || arch.starts_with("armv7")
            || arch.starts_with("riscv32");
        if is_32 {
            Self::ILP32
        } else if triple.contains("windows") {
            Self::LLP64
        } else {
            Self::LP64
        }
    }

    fn pointer_bytes(self) -> u64 {
        u64::from(self.pointer_bits / 8)
    }
}

impl Default for CTarget {
    fn default() -> Self {
        Self::host()
    }
}

/// One parameter of a C function prototype.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CParam {
    pub name: Option<String>,
    pub ty: CType,
}

/// A C function prototype projected from a header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CFnSig {
    pub name: String,
    pub params: Vec<CParam>,
    pub ret: CType,
    pub variadic: bool,
}

impl CFnSig {
    /// FFI-7: every function pointer parameter with the `void *` parameter that passes its user
    /// data and the callback parameter that receives it. The user data is passed by the `void *`
    /// parameter right after the callback, else right before it. The callback receives it in its
    /// first parameter if that is a `void *`, else in its last; when both are, `explicit` must
    /// name the parameter (`ffi.callback(f, user_data: N)`). `Err` says why a callback cannot
    /// take an Avocet function.
    pub fn callback_context(&self, param: usize) -> Option<usize> {
        let is_context = |i: usize| self.params.get(i).is_some_and(|p| p.ty.is_void_ptr());
        if is_context(param + 1) {
            Some(param + 1)
        } else if param > 0 && is_context(param - 1) {
            Some(param - 1)
        } else {
            None
        }
    }

    /// The callback binding of parameter `param`; see [`Self::callback_context`].
    pub fn callback_binding(
        &self,
        param: usize,
        explicit: Option<u32>,
    ) -> Result<CallbackBinding, String> {
        let Some(CParam {
            ty: CType::Fn(callback),
            name,
        }) = self.params.get(param)
        else {
            return Err(format!("parameter {} is not a function pointer", param + 1));
        };
        let label = name
            .as_deref()
            .map_or_else(|| format!("parameter {}", param + 1), |n| format!("'{n}'"));
        let Some(context) = self.callback_context(param) else {
            return Err(format!(
                "C function '{}' has no 'void *' user-data parameter next to its callback {label}",
                self.name
            ));
        };
        if callback.variadic {
            return Err(format!("the callback {label} is variadic"));
        }
        let ends = callback.params.len();
        let first = ends > 0 && callback.params[0].is_void_ptr();
        let last = ends > 1 && callback.params[ends - 1].is_void_ptr();
        let user_data = match explicit {
            Some(index) => {
                let i = index as usize;
                if i >= ends {
                    return Err(format!(
                        "the callback {label} has {ends} parameter(s); user_data: {i} names none (it counts from 0)"
                    ));
                }
                if !callback.params[i].is_void_ptr() {
                    return Err(format!(
                        "parameter {i} of the callback {label} is not a 'void *' (user_data counts from 0)"
                    ));
                }
                i
            }
            None if first && last => {
                return Err(format!(
                    "the callback {label} has 'void *' first and last parameters; choose the one that receives the user data with 'ffi.callback(f, user_data: 0)' or 'ffi.callback(f, user_data: {})'",
                    ends - 1
                ));
            }
            None if first => 0,
            None if last => ends - 1,
            None => {
                return Err(format!(
                    "the callback {label} has no first or last 'void *' parameter to receive the user data"
                ));
            }
        };
        Ok(CallbackBinding {
            param,
            context,
            user_data,
        })
    }

    /// Renders the prototype in C syntax, e.g. `int sqlite3_open(const char* filename, sqlite3** ppDb)`.
    pub fn to_c_string(&self) -> String {
        let mut params: Vec<String> = self
            .params
            .iter()
            .map(|p| match &p.name {
                Some(n) => format!("{} {n}", p.ty.to_c_string()),
                None => p.ty.to_c_string(),
            })
            .collect();
        if self.variadic {
            params.push("...".to_string());
        }
        if params.is_empty() {
            params.push("void".to_string());
        }
        format!(
            "{} {}({})",
            self.ret.to_c_string(),
            self.name,
            params.join(", ")
        )
    }
}

/// How one callback parameter of a C function receives an Avocet function (FFI-7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallbackBinding {
    /// The function pointer parameter.
    pub param: usize,
    /// The `void *` parameter of the C function that passes the user data.
    pub context: usize,
    /// The callback parameter that receives the user data.
    pub user_data: usize,
}

/// One field of a `c_layout` struct.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CField {
    pub name: String,
    pub ty: CType,
    /// Byte offset from the start of the struct (C ABI natural alignment).
    pub offset: u64,
}

/// A C struct with a fully known `c_layout` (no bitfields, unions or unknown members).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CStruct {
    pub name: String,
    pub fields: Vec<CField>,
    pub size: u64,
    pub align: u64,
}

impl CStruct {
    pub fn field(&self, name: &str) -> Option<&CField> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// Renders the struct in C syntax with offsets, for MCP symbol queries.
    pub fn to_c_string(&self) -> String {
        let fields: Vec<String> = self
            .fields
            .iter()
            .map(|f| format!("{} {}; /* +{} */", f.ty.to_c_string(), f.name, f.offset))
            .collect();
        format!(
            "struct {} {{ {} }} /* size {}, align {} */",
            self.name,
            fields.join(" "),
            self.size,
            self.align
        )
    }
}

/// Scanned API surface of one C header.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CHeader {
    pub functions: BTreeMap<String, CFnSig>,
    /// Struct / enum / typedef names declared by the header (opaque handles included).
    pub types: BTreeSet<String>,
    /// Resolved `typedef` aliases (`sqlite3_int64` → `int64_t`); identity typedefs of opaque
    /// handles (`typedef struct sqlite3 sqlite3;`) are not recorded.
    #[serde(default)]
    pub typedefs: BTreeMap<String, CType>,
    /// `c_layout` structs with computed field offsets.
    #[serde(default)]
    pub structs: BTreeMap<String, CStruct>,
    /// Object-like integer `#define` constants and enumerators.
    #[serde(default)]
    pub constants: BTreeMap<String, i64>,
    /// Structs without a `c_layout`, by tag, with the member that prevents one (`a bitfield`,
    /// `a union member`).
    #[serde(default)]
    pub unsupported_structs: BTreeMap<String, String>,
    /// FFI-9: functions declared with the C++ ABI, with the construct that shows it (`a
    /// namespace`, `extern "C++"`, `a template`, `a reference parameter`). Avocet calls only C
    /// functions, so `check` diagnoses these instead of reporting them undefined.
    #[serde(default)]
    pub cpp_functions: BTreeMap<String, String>,
    /// Preprocessor error from the infallible in-memory parse helpers; file loading returns it
    /// as `io::Error` instead. An errored projection contains no declarations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_error: Option<String>,
    /// Data model the layouts and `long` widths were computed for.
    #[serde(default)]
    pub target: CTarget,
}

impl CHeader {
    pub fn function(&self, name: &str) -> Option<&CFnSig> {
        self.functions.get(name)
    }

    pub fn constant(&self, name: &str) -> Option<i64> {
        self.constants.get(name).copied()
    }

    /// Looks up a `c_layout` struct by tag or typedef name.
    pub fn struct_layout(&self, name: &str) -> Option<&CStruct> {
        if let Some(s) = self.structs.get(name) {
            return Some(s);
        }
        match self.typedefs.get(name) {
            Some(CType::Named(tag)) if tag != name => self.structs.get(tag),
            _ => None,
        }
    }

    /// FFI-6: the `c_layout` struct `name` (tag or typedef) when its values can cross the FFI
    /// boundary by value: every member, also of nested structs, is a C scalar, a data pointer
    /// or a nested `c_layout` struct. `Err` names what prevents it.
    pub fn by_value_struct(&self, name: &str) -> Result<&CStruct, String> {
        self.by_value_struct_depth(name, 0)
    }

    fn by_value_struct_depth(&self, name: &str, depth: usize) -> Result<&CStruct, String> {
        let Some(layout) = self.struct_layout(name) else {
            let tag = match self.typedefs.get(name) {
                Some(CType::Named(tag)) => tag.as_str(),
                _ => name,
            };
            return Err(match self.unsupported_structs.get(tag) {
                Some(reason) => format!("C struct '{name}' has {reason}"),
                None => {
                    format!("C type '{name}' is opaque: the header does not define its members")
                }
            });
        };
        if depth > 16 {
            return Err(format!("C struct '{name}' nests too deeply"));
        }
        for field in &layout.fields {
            match &field.ty {
                CType::Array { .. } => {
                    return Err(format!(
                        "C struct '{name}' has the fixed-length array field '{}'",
                        field.name
                    ));
                }
                CType::Unknown(_) | CType::Fn(_) => {
                    return Err(format!(
                        "C struct '{name}' has the function pointer field '{}'",
                        field.name
                    ));
                }
                CType::Named(inner) => {
                    self.by_value_struct_depth(inner, depth + 1)?;
                }
                CType::Void => return Err(format!("C struct '{name}' has a 'void' field")),
                _ => {}
            }
        }
        Ok(layout)
    }

    /// `(size, align)` of `ty` under this header's target data model, or `None` for
    /// incomplete types (opaque handles, `void`, unions).
    pub fn layout_of(&self, ty: &CType) -> Option<(u64, u64)> {
        self.layout_of_depth(ty, 0)
    }

    fn layout_of_depth(&self, ty: &CType, depth: usize) -> Option<(u64, u64)> {
        if depth > 16 {
            return None;
        }
        let ptr = self.target.pointer_bytes();
        match ty {
            CType::Void => None,
            CType::Bool | CType::Char { .. } => Some((1, 1)),
            CType::Int { bits, .. } => {
                let b = u64::from(*bits / 8);
                Some((b, b))
            }
            CType::Float => Some((4, 4)),
            CType::Double => Some((8, 8)),
            CType::Ptr { .. } => Some((ptr, ptr)),
            CType::Fn(_) => Some((ptr, ptr)),
            CType::Unknown(k) if k == "fn_ptr" => Some((ptr, ptr)),
            CType::Unknown(_) => None,
            CType::Array { elem, len } => {
                let (s, a) = self.layout_of_depth(elem, depth + 1)?;
                Some((s * len, a))
            }
            CType::Named(n) => {
                if let Some(s) = self.structs.get(n) {
                    return Some((s.size, s.align));
                }
                if let Some(t) = self.typedefs.get(n) {
                    return self.layout_of_depth(t, depth + 1);
                }
                // `enum X` members are `int`-sized.
                self.enum_tags_contains(n).then_some((4, 4))
            }
        }
    }

    fn enum_tags_contains(&self, n: &str) -> bool {
        self.types.contains(&format!("enum {n}"))
    }
}

/// Resolves a `use c "header.h"` path: first relative to the importing source file's
/// directory, then each `include_dirs` entry, then every directory listed in the
/// `AVOCET_C_INCLUDE_PATH` environment variable.
pub fn resolve_header(
    header: &str,
    from_dir: Option<&Path>,
    include_dirs: &[PathBuf],
) -> Option<PathBuf> {
    let direct = Path::new(header);
    if direct.is_absolute() {
        return direct.is_file().then(|| direct.to_path_buf());
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = from_dir {
        candidates.push(dir.join(header));
    }
    candidates.extend(include_dirs.iter().map(|d| d.join(header)));
    if let Some(env) = std::env::var_os("AVOCET_C_INCLUDE_PATH") {
        candidates.extend(std::env::split_paths(&env).map(|d| d.join(header)));
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Default native library linked for a `use c "header.h"` import: the header's file stem
/// (`sqlite3.h` → `sqlite3`, `winsqlite/winsqlite3.h` → `winsqlite3`, `zlib.h` → `z`).
/// C runtime / OS headers that every executable already links return `None`.
pub fn default_link_library(header: &str) -> Option<String> {
    let stem = Path::new(header).file_stem()?.to_str()?;
    const BUILTIN: &[&str] = &[
        "assert", "ctype", "errno", "fcntl", "float", "inttypes", "limits", "locale", "math",
        "setjmp", "signal", "stdarg", "stdbool", "stddef", "stdint", "stdio", "stdlib", "string",
        "strings", "time", "unistd", "wchar", "wctype", "pthread", "dlfcn", "windows", "io",
        "process", "malloc", "memory",
    ];
    if BUILTIN.contains(&stem) || stem.starts_with("avocet_demo_") {
        return None;
    }
    Some(match stem {
        "zlib" => "z".to_string(),
        other => other.to_string(),
    })
}

/// Scans C header source text for the host data model.
pub fn parse_c_header(src: &str) -> CHeader {
    parse_c_header_for(src, CTarget::host())
}

/// Scans C header source text, computing `long` widths and struct layouts for `target`.
pub fn parse_c_header_for(src: &str, target: CTarget) -> CHeader {
    parse_c_header_with_state(src, target, &mut ScanState::for_triple(None))
}

/// Scans source text with predefined macros for an explicit target triple.
pub fn parse_c_header_for_triple(src: &str, triple: &str) -> CHeader {
    parse_c_header_with_state(
        src,
        CTarget::from_triple(triple),
        &mut ScanState::for_triple(Some(triple)),
    )
}

fn parse_c_header_with_state(src: &str, target: CTarget, state: &mut ScanState) -> CHeader {
    match scan_source(src, state, |arg, state, _, _| {
        unresolved_include(arg, state);
        Ok(())
    }) {
        Ok((cleaned, defines)) => project_header(&cleaned, &defines, target),
        Err(error) => CHeader {
            target,
            scan_error: Some(error.to_string()),
            ..CHeader::default()
        },
    }
}

/// Projects a header file and its resolvable quoted and angle-bracket includes.
/// The scan visits each canonical file once and follows at most 32 nesting levels.
pub fn load_c_header(path: &Path, include_dirs: &[PathBuf]) -> io::Result<CHeader> {
    load_c_header_for(path, include_dirs, None)
}

/// Projects a header using the target triple for both C data layout and predefined macros.
/// `None` selects the compiler host, as in [`load_c_header`].
pub fn load_c_header_for(
    path: &Path,
    include_dirs: &[PathBuf],
    triple: Option<&str>,
) -> io::Result<CHeader> {
    let mut state = ScanState::for_triple(triple);
    state.include_dirs = include_dirs.to_vec();
    let (cleaned, defines) = scan_file(path, include_dirs, &mut state, 0)?;
    let target = triple.map_or_else(CTarget::host, CTarget::from_triple);
    Ok(project_header(&cleaned, &defines, target))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum MacroDef {
    Object(String),
    Unknown,
    MinVersion(i64),
    Function {
        params: Vec<String>,
        body: Vec<PpTok>,
    },
    FunctionUnknown,
    BuiltinOp,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PpTok {
    Ident(String),
    Number(String),
    Op(&'static str),
    Char(char),
    Str(String),
    Ellipsis,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScanState {
    macros: BTreeMap<String, MacroDef>,
    defines: Vec<String>,
    pragma_once: BTreeSet<PathBuf>,
    current_path: Option<PathBuf>,
    include_dirs: Vec<PathBuf>,
    active_files: BTreeSet<PathBuf>,
    include_visits: BTreeSet<PathBuf>,
    include_attempts: BTreeSet<String>,
    /// Headers that were not found, in order. They may define any ordinary macro.
    missing_includes: Vec<String>,
    explicitly_undefined: BTreeSet<String>,
    uncertain_definitions: BTreeSet<String>,
    /// Uncertain definitions that are 0 in every compiler release that has them, so an `#if`
    /// reads 0 either way.
    zero_if_defined: BTreeSet<String>,
    /// Clang replaces trigraphs in C17 mode except for MSVC targets.
    trigraphs: bool,
    char_unsigned: bool,
    wchar_unsigned: bool,
}

impl ScanState {
    fn add_missing_include(&mut self, directive: &str) {
        let name = directive.trim().to_string();
        if !self.missing_includes.contains(&name) {
            self.missing_includes.push(name);
        }
    }

    fn missing_includes_note(&self) -> String {
        if self.missing_includes.is_empty() {
            return String::new();
        }
        format!("; headers not found: {}", self.missing_includes.join(", "))
    }

    fn for_triple(triple: Option<&str>) -> Self {
        let mut macros: BTreeMap<String, MacroDef> = BTreeMap::new();
        let insert_obj = |map: &mut BTreeMap<String, MacroDef>, name: &str, value: &str| {
            map.insert(name.into(), MacroDef::Object(value.into()));
        };
        let triple = triple.map(str::to_ascii_lowercase);
        let windows = triple
            .as_deref()
            .map_or(cfg!(windows), |t| t.contains("windows"));
        let apple = triple
            .as_deref()
            .map_or(cfg!(target_vendor = "apple"), |t| {
                t.contains("apple") || t.contains("darwin")
            });
        let linux = triple
            .as_deref()
            .map_or(cfg!(target_os = "linux"), |t| t.contains("linux"));
        let arch = triple
            .as_deref()
            .and_then(|t| t.split('-').next())
            .unwrap_or(if cfg!(target_arch = "x86_64") {
                "x86_64"
            } else if cfg!(target_arch = "x86") {
                "i686"
            } else if cfg!(target_arch = "aarch64") {
                "aarch64"
            } else if cfg!(target_arch = "arm") {
                "arm"
            } else if cfg!(target_arch = "wasm32") {
                "wasm32"
            } else {
                ""
            });
        let model = triple
            .as_deref()
            .map_or_else(CTarget::host, CTarget::from_triple);
        insert_obj(&mut macros, "__STDC__", "1");
        insert_obj(&mut macros, "__STDC_VERSION__", "201710L");
        insert_obj(&mut macros, "__STDC_HOSTED__", "1");
        for (name, value) in [
            ("__clang__", "1"),
            ("__ORDER_LITTLE_ENDIAN__", "1234"),
            ("__ORDER_BIG_ENDIAN__", "4321"),
            ("__ORDER_PDP_ENDIAN__", "3412"),
            ("__BYTE_ORDER__", "__ORDER_LITTLE_ENDIAN__"),
            ("__SIZEOF_SHORT__", "2"),
            ("__SIZEOF_FLOAT__", "4"),
            ("__SIZEOF_DOUBLE__", "8"),
            ("__INT_MAX__", "2147483647"),
            ("__SHRT_MAX__", "32767"),
            ("__SCHAR_MAX__", "127"),
            ("__LONG_LONG_MAX__", "9223372036854775807LL"),
            ("__SIG_ATOMIC_MAX__", "2147483647"),
            ("__SIG_ATOMIC_WIDTH__", "32"),
        ] {
            insert_obj(&mut macros, name, value);
        }
        macros.insert("__clang_major__".into(), MacroDef::MinVersion(17));
        macros.insert("__clang_minor__".into(), MacroDef::MinVersion(0));
        macros.insert("__clang_patchlevel__".into(), MacroDef::MinVersion(0));
        macros.insert("__clang_version__".into(), MacroDef::Unknown);
        macros.insert("__VERSION__".into(), MacroDef::Unknown);
        let msvc = windows && triple.as_deref().is_none_or(|t| t.contains("msvc"));
        if msvc {
            macros.remove("__STDC__");
            insert_obj(&mut macros, "_MSC_EXTENSIONS", "1");
            macros.insert("_MSC_VER".into(), MacroDef::MinVersion(1900));
            macros.insert("_MSC_FULL_VER".into(), MacroDef::MinVersion(0));
            macros.insert("_MSC_BUILD".into(), MacroDef::MinVersion(0));
        } else {
            for (name, value) in [
                ("__GNUC__", "4"),
                ("__GNUC_MINOR__", "2"),
                ("__GNUC_PATCHLEVEL__", "1"),
            ] {
                insert_obj(&mut macros, name, value);
            }
        }
        if windows {
            insert_obj(&mut macros, "_WIN32", "1");
            if model.pointer_bits == 64 {
                insert_obj(&mut macros, "_WIN64", "1");
            }
        }
        if apple {
            insert_obj(&mut macros, "__APPLE__", "1");
            insert_obj(&mut macros, "__MACH__", "1");
            insert_obj(&mut macros, "__STDC_NO_THREADS__", "1");
        }
        if linux {
            insert_obj(&mut macros, "__linux__", "1");
            insert_obj(&mut macros, "__linux", "1");
            insert_obj(&mut macros, "__gnu_linux__", "1");
        }
        if !windows && !apple && !arch.starts_with("wasm") {
            insert_obj(&mut macros, "__unix__", "1");
            insert_obj(&mut macros, "__unix", "1");
        }
        if triple.as_deref().is_some_and(|t| t.contains("freebsd")) {
            insert_obj(&mut macros, "__FreeBSD__", "1");
        }
        if triple.as_deref().is_some_and(|t| t.contains("netbsd")) {
            insert_obj(&mut macros, "__NetBSD__", "1");
        }
        if triple.as_deref().is_some_and(|t| t.contains("openbsd")) {
            insert_obj(&mut macros, "__OpenBSD__", "1");
        }
        if arch.starts_with("wasm") {
            insert_obj(&mut macros, "__wasm__", "1");
        }
        if triple.as_deref().is_some_and(|t| t.contains("wasi")) {
            insert_obj(&mut macros, "__wasi__", "1");
        }
        match arch {
            "x86_64" | "amd64" => {
                insert_obj(&mut macros, "__x86_64__", "1");
                for name in ["__x86_64", "__amd64", "__amd64__"] {
                    insert_obj(&mut macros, name, "1");
                }
                for name in [
                    "__MMX__",
                    "__SSE__",
                    "__SSE2__",
                    "__SSE_MATH__",
                    "__SSE2_MATH__",
                ] {
                    insert_obj(&mut macros, name, "1");
                }
                if msvc {
                    for name in ["_M_X64", "_M_AMD64"] {
                        insert_obj(&mut macros, name, "100");
                    }
                    for name in ["_M_FP_CONTRACT", "_M_FP_PRECISE"] {
                        insert_obj(&mut macros, name, "1");
                    }
                }
            }
            "i386" | "i586" | "i686" | "x86" => {
                insert_obj(&mut macros, "__i386__", "1");
                if msvc {
                    insert_obj(&mut macros, "_M_IX86", "600");
                }
            }
            "aarch64" | "arm64" => {
                insert_obj(&mut macros, "__aarch64__", "1");
                for name in [
                    "__AARCH64EL__",
                    "__AARCH64_CMODEL_SMALL__",
                    "__ARM_64BIT_STATE",
                    "__ARM_ARCH_ISA_A64",
                    "__ARM_FEATURE_CLZ",
                    "__ARM_FEATURE_DIRECTED_ROUNDING",
                    "__ARM_FEATURE_DIV",
                    "__ARM_FEATURE_FMA",
                    "__ARM_FEATURE_IDIV",
                    "__ARM_FEATURE_NUMERIC_MAXMIN",
                    "__ARM_FEATURE_UNALIGNED",
                    "__ARM_FP16_ARGS",
                    "__ARM_FP16_FORMAT_IEEE",
                    "__ARM_NEON",
                    "__ARM_PCS_AAPCS64",
                ] {
                    insert_obj(&mut macros, name, "1");
                }
                insert_obj(&mut macros, "__ARM_ARCH", "8");
                insert_obj(&mut macros, "__ARM_ARCH_PROFILE", "'A'");
                insert_obj(&mut macros, "__ARM_ALIGN_MAX_STACK_PWR", "4");
                insert_obj(&mut macros, "__ARM_FEATURE_LDREX", "0xF");
                insert_obj(&mut macros, "__ARM_FP", "0xE");
                insert_obj(&mut macros, "__ARM_NEON_FP", "0xE");
                insert_obj(&mut macros, "__ARM_SIZEOF_MINIMAL_ENUM", "4");
                insert_obj(&mut macros, "__ARM_SIZEOF_WCHAR_T", "4");
                if msvc {
                    insert_obj(&mut macros, "_M_ARM64", "1");
                }
                if apple {
                    insert_obj(&mut macros, "__APPLE_CC__", "6000");
                    insert_obj(&mut macros, "__ARM64_ARCH_8__", "1");
                    insert_obj(&mut macros, "__AARCH64_SIMD__", "1");
                    insert_obj(&mut macros, "__ARM_NEON__", "1");
                    for name in ["__arm64", "__arm64__"] {
                        insert_obj(&mut macros, name, "1");
                    }
                }
            }
            "arm" | "armv7" | "armv7a" => {
                insert_obj(&mut macros, "__arm__", "1");
            }
            "wasm32" => {
                insert_obj(&mut macros, "__wasm32__", "1");
            }
            "riscv64gc" | "riscv64" => {
                insert_obj(&mut macros, "__riscv", "1");
                insert_obj(&mut macros, "__riscv_xlen", "64");
            }
            _ => {}
        }
        macros.insert(
            "__SIZEOF_POINTER__".into(),
            MacroDef::Object((model.pointer_bits / 8).to_string()),
        );
        macros.insert(
            "__SIZEOF_LONG__".into(),
            MacroDef::Object((model.long_bits / 8).to_string()),
        );
        insert_obj(&mut macros, "__SIZEOF_INT__", "4");
        insert_obj(&mut macros, "__SIZEOF_LONG_LONG__", "8");
        insert_obj(&mut macros, "__CHAR_BIT__", "8");
        for name in ["__SIZEOF_SIZE_T__", "__SIZEOF_PTRDIFF_T__"] {
            macros.insert(
                name.into(),
                MacroDef::Object((model.pointer_bits / 8).to_string()),
            );
        }
        insert_obj(
            &mut macros,
            "__SIZEOF_WCHAR_T__",
            if windows { "2" } else { "4" },
        );
        insert_obj(
            &mut macros,
            "__SIZEOF_LONG_DOUBLE__",
            if windows || (apple && matches!(arch, "aarch64" | "arm64")) {
                "8"
            } else {
                "16"
            },
        );
        if model.pointer_bits == 64 {
            insert_obj(&mut macros, "__SIZEOF_INT128__", "16");
        }
        if !windows && !apple && matches!(arch, "x86_64" | "amd64") {
            insert_obj(&mut macros, "__SIZEOF_FLOAT128__", "16");
        }
        let unsigned_char = !windows
            && !apple
            && (arch.starts_with("aarch64")
                || arch.starts_with("arm")
                || arch.starts_with("riscv"));
        if unsigned_char {
            insert_obj(&mut macros, "__CHAR_UNSIGNED__", "1");
        }
        let unsigned_wchar = windows || (!apple && arch.starts_with("aarch64"));
        if unsigned_wchar {
            insert_obj(&mut macros, "__WCHAR_UNSIGNED__", "1");
        }
        insert_obj(
            &mut macros,
            "__WCHAR_MAX__",
            if windows {
                "65535"
            } else if unsigned_wchar {
                "4294967295U"
            } else {
                "2147483647"
            },
        );
        insert_obj(
            &mut macros,
            "__LONG_MAX__",
            if model.long_bits == 64 {
                "9223372036854775807L"
            } else {
                "2147483647L"
            },
        );
        let signed64 = if model.long_bits == 64 {
            "9223372036854775807L"
        } else {
            "9223372036854775807LL"
        };
        let unsigned64 = if model.long_bits == 64 {
            "18446744073709551615UL"
        } else {
            "18446744073709551615ULL"
        };
        for (bits, signed, unsigned) in [
            (8, "127", "255"),
            (16, "32767", "65535"),
            (32, "2147483647", "4294967295U"),
            (64, signed64, unsigned64),
        ] {
            for prefix in ["", "_FAST", "_LEAST"] {
                macros.insert(
                    format!("__INT{prefix}{bits}_MAX__"),
                    MacroDef::Object(signed.into()),
                );
                macros.insert(
                    format!("__UINT{prefix}{bits}_MAX__"),
                    MacroDef::Object(unsigned.into()),
                );
                if !prefix.is_empty() {
                    macros.insert(
                        format!("__INT{prefix}{bits}_WIDTH__"),
                        MacroDef::Object(bits.to_string()),
                    );
                }
            }
        }
        for (name, value) in [
            ("__INTMAX_MAX__", signed64),
            ("__UINTMAX_MAX__", unsigned64),
            (
                "__INTPTR_MAX__",
                if model.pointer_bits == 64 {
                    signed64
                } else {
                    "2147483647"
                },
            ),
            (
                "__PTRDIFF_MAX__",
                if model.pointer_bits == 64 {
                    signed64
                } else {
                    "2147483647"
                },
            ),
            (
                "__UINTPTR_MAX__",
                if model.pointer_bits == 64 {
                    unsigned64
                } else {
                    "4294967295U"
                },
            ),
            (
                "__SIZE_MAX__",
                if model.pointer_bits == 64 {
                    unsigned64
                } else {
                    "4294967295U"
                },
            ),
            (
                "__WINT_MAX__",
                if windows {
                    "65535"
                } else if apple {
                    "2147483647"
                } else {
                    "4294967295U"
                },
            ),
        ] {
            insert_obj(&mut macros, name, value);
        }
        for (name, value) in [
            ("__INT_WIDTH__", 32),
            ("__SHRT_WIDTH__", 16),
            ("__LLONG_WIDTH__", 64),
            ("__INTMAX_WIDTH__", 64),
            ("__UINTMAX_WIDTH__", 64),
            ("__LONG_WIDTH__", model.long_bits),
            ("__POINTER_WIDTH__", model.pointer_bits),
            ("__SIZE_WIDTH__", model.pointer_bits),
            ("__PTRDIFF_WIDTH__", model.pointer_bits),
            ("__INTPTR_WIDTH__", model.pointer_bits),
            ("__UINTPTR_WIDTH__", model.pointer_bits),
            ("__WCHAR_WIDTH__", if windows { 16 } else { 32 }),
            ("__WINT_WIDTH__", if windows { 16 } else { 32 }),
            ("__SIZEOF_WINT_T__", if windows { 2 } else { 4 }),
        ] {
            macros.insert(name.into(), MacroDef::Object(value.to_string()));
        }
        if apple {
            // The deployment target, from an option, `MACOSX_DEPLOYMENT_TARGET`, the SDK or the
            // macOS version of the build host.
            for name in [
                "__ENVIRONMENT_MAC_OS_X_VERSION_MIN_REQUIRED__",
                "__ENVIRONMENT_OS_VERSION_MIN_REQUIRED__",
            ] {
                macros.insert(name.into(), MacroDef::Unknown);
            }
        }
        // 8 before clang 20, then 1.
        macros.insert("__BOOL_WIDTH__".into(), MacroDef::Unknown);
        if model.pointer_bits == 64 && !windows {
            insert_obj(&mut macros, "__LP64__", "1");
            insert_obj(&mut macros, "_LP64", "1");
        }
        if model.pointer_bits == 32 {
            insert_obj(&mut macros, "__ILP32__", "1");
        }
        let table_target = match (arch, windows, linux, apple) {
            ("x86_64" | "amd64", true, _, _) => Some("x86_64-pc-windows-msvc"),
            ("x86_64" | "amd64", _, true, _) => Some("x86_64-unknown-linux-gnu"),
            ("aarch64" | "arm64", _, true, _) => Some("aarch64-unknown-linux-gnu"),
            ("aarch64" | "arm64", _, _, true) => Some("aarch64-apple-darwin"),
            ("riscv64" | "riscv64gc", _, true, _) => Some("riscv64gc-unknown-linux-gnu"),
            _ => None,
        };
        // Only newer supported clang releases define these. The table lists them for its targets.
        let mut uncertain_definitions: BTreeSet<String> =
            ["__SIG_ATOMIC_MIN__", "__WCHAR_MIN__", "__WINT_MIN__"]
                .map(String::from)
                .into();
        if matches!(arch, "aarch64" | "arm64") {
            uncertain_definitions.insert("__ARM_PREFETCH_RANGE".into());
        }
        let mut zero_if_defined = BTreeSet::new();
        if let Some(target) = table_target {
            let entries: Vec<_> = include_str!("clang_predefined.txt")
                .lines()
                .filter_map(|line| {
                    let mut fields = line.splitn(4, '\t');
                    (fields.next()? == target).then(|| {
                        (
                            fields.next().unwrap_or(""),
                            fields.next().unwrap_or(""),
                            fields.next().unwrap_or(""),
                        )
                    })
                })
                .collect();
            let names: BTreeSet<_> = entries.iter().map(|(name, _, _)| *name).collect();
            let version_values: BTreeMap<_, _> = macros
                .iter()
                .filter(|(name, _)| {
                    matches!(
                        name.as_str(),
                        "__clang_major__"
                            | "__clang_minor__"
                            | "__clang_patchlevel__"
                            | "__clang_version__"
                            | "__VERSION__"
                            | "_MSC_VER"
                            | "_MSC_FULL_VER"
                            | "_MSC_BUILD"
                    )
                })
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            macros.clear();
            for (name, stability, value) in entries {
                if matches!(stability, "P" | "p") {
                    uncertain_definitions.insert(name.to_string());
                    if stability == "p" && value == "0" {
                        zero_if_defined.insert(name.to_string());
                    }
                    continue;
                }
                let def = if matches!(stability, "V" | "v") {
                    MacroDef::Unknown
                } else if value == "__avocet_function_macro__" {
                    MacroDef::FunctionUnknown
                } else if value.is_empty() {
                    MacroDef::Object(String::new())
                } else {
                    let integer = tokenize(value).iter().all(|t| match t {
                        Tok::Number(n) => parse_c_int_literal(n).is_some(),
                        Tok::Ident(n) => names.contains(n.as_str()),
                        Tok::Punct(c) => "()+-*/%<>=!~&|^?:".contains(*c),
                        _ => false,
                    });
                    if integer {
                        MacroDef::Object(value.into())
                    } else {
                        MacroDef::Unknown
                    }
                };
                macros.insert(name.into(), def);
            }
            macros.extend(version_values);
        }
        // Dynamic built-in macros not listed in `clang -dM`: defined with unknown values.
        for name in [
            "__DATE__",
            "__TIME__",
            "__FILE__",
            "__LINE__",
            "__TIMESTAMP__",
            "__COUNTER__",
            "__INCLUDE_LEVEL__",
            "__BASE_FILE__",
            "__FILE_NAME__",
            "__FLT_EVAL_METHOD__",
        ] {
            macros.insert(name.into(), MacroDef::Unknown);
        }
        for name in [
            "__has_include",
            "__has_include_next",
            "__has_attribute",
            "__has_builtin",
            "__has_feature",
            "__has_extension",
            "__has_declspec_attribute",
            "__has_warning",
            "__is_identifier",
            "__building_module",
            "__is_target_arch",
            "__is_target_vendor",
            "__is_target_os",
            "__is_target_environment",
            "__is_target_variant_os",
            "__is_target_variant_environment",
            "_Pragma",
        ] {
            macros.insert(name.into(), MacroDef::BuiltinOp);
        }
        if msvc {
            for name in ["__pragma", "__identifier"] {
                macros.insert(name.into(), MacroDef::BuiltinOp);
            }
        }
        // Absent from some supported clang releases or language modes.
        for name in [
            "__has_c_attribute",
            "__has_embed",
            "__has_constexpr_builtin",
        ] {
            uncertain_definitions.insert(name.into());
        }
        Self {
            macros,
            defines: Vec::new(),
            pragma_once: BTreeSet::new(),
            current_path: None,
            include_dirs: Vec::new(),
            active_files: BTreeSet::new(),
            include_visits: BTreeSet::new(),
            include_attempts: BTreeSet::new(),
            missing_includes: Vec::new(),
            explicitly_undefined: BTreeSet::new(),
            uncertain_definitions,
            zero_if_defined,
            trigraphs: !msvc,
            char_unsigned: unsigned_char,
            wchar_unsigned: unsigned_wchar,
        }
    }
}

fn scan_file(
    path: &Path,
    include_dirs: &[PathBuf],
    state: &mut ScanState,
    depth: usize,
) -> io::Result<(String, Vec<String>)> {
    const MAX_INCLUDE_DEPTH: usize = 32;
    if depth > MAX_INCLUDE_DEPTH {
        return Err(io::Error::other(format!(
            "C header include depth exceeds {MAX_INCLUDE_DEPTH}: {}",
            path.display()
        )));
    }
    let canonical = path.canonicalize()?;
    if state.pragma_once.contains(&canonical) || state.active_files.contains(&canonical) {
        return Ok((String::new(), Vec::new()));
    }
    state.include_visits.insert(canonical.clone());
    state.active_files.insert(canonical.clone());
    let saved_defines = state.defines.len();
    let text = fs::read_to_string(path)?;
    let previous_path = state.current_path.replace(canonical.clone());
    let (out, _) = scan_source(&text, state, |directive, state, out, depth| {
        let (name, closing, from_dir) = match directive.as_bytes().first() {
            Some(b'"') => (&directive[1..], '"', path.parent()),
            Some(b'<') => (&directive[1..], '>', None),
            _ => {
                state.add_missing_include(directive);
                return Ok(());
            }
        };
        if let Some((name, _)) = name.split_once(closing) {
            if let Some(include) = resolve_header(name, from_dir, include_dirs) {
                let (text, _) = scan_file(&include, include_dirs, state, depth + 1)?;
                out.push_str(&text);
                out.push('\n');
            } else {
                unresolved_include(directive, state);
            }
        } else {
            state.add_missing_include(directive);
        }
        Ok(())
    })
    .map_err(|error: io::Error| io::Error::other(format!("{}: {error}", path.display())))?;
    state.current_path = previous_path;
    state.active_files.remove(&canonical);
    Ok((
        out,
        state
            .defines
            .get(saved_defines..)
            .unwrap_or_default()
            .to_vec(),
    ))
}

fn standard_c_header(name: &str) -> bool {
    matches!(
        name,
        "assert.h"
            | "complex.h"
            | "ctype.h"
            | "errno.h"
            | "fenv.h"
            | "float.h"
            | "inttypes.h"
            | "iso646.h"
            | "limits.h"
            | "locale.h"
            | "math.h"
            | "setjmp.h"
            | "signal.h"
            | "stdalign.h"
            | "stdarg.h"
            | "stdatomic.h"
            | "stdbool.h"
            | "stddef.h"
            | "stdint.h"
            | "stdio.h"
            | "stdlib.h"
            | "stdnoreturn.h"
            | "string.h"
            | "tgmath.h"
            | "threads.h"
            | "time.h"
            | "uchar.h"
            | "wchar.h"
            | "wctype.h"
    )
}

fn unresolved_include(arg: &str, state: &mut ScanState) {
    let name = arg
        .trim()
        .trim_start_matches(['<', '"'])
        .split(['>', '"'])
        .next()
        .unwrap_or("");
    if name == "stdarg.h" {
        for key in ["va_start", "va_arg", "va_end", "va_copy"] {
            state.macros.insert(key.into(), MacroDef::FunctionUnknown);
        }
        return;
    }
    // C17 fixes every macro of these headers.
    let fixed: &[(&str, &str)] = match name {
        "stdbool.h" => &[
            ("bool", "_Bool"),
            ("true", "1"),
            ("false", "0"),
            ("__bool_true_false_are_defined", "1"),
        ],
        "stdalign.h" => &[
            ("alignas", "_Alignas"),
            ("alignof", "_Alignof"),
            ("__alignas_is_defined", "1"),
            ("__alignof_is_defined", "1"),
        ],
        "stdnoreturn.h" => &[("noreturn", "_Noreturn")],
        "iso646.h" => &[
            ("and", "&&"),
            ("and_eq", "&="),
            ("bitand", "&"),
            ("bitor", "|"),
            ("compl", "~"),
            ("not", "!"),
            ("not_eq", "!="),
            ("or", "||"),
            ("or_eq", "|="),
            ("xor", "^"),
            ("xor_eq", "^="),
        ],
        _ => &[],
    };
    if !fixed.is_empty() {
        for (key, value) in fixed {
            state
                .macros
                .insert((*key).into(), MacroDef::Object((*value).into()));
        }
        return;
    }
    if name == "stddef.h" {
        state.macros.insert("NULL".into(), MacroDef::Unknown);
        state
            .macros
            .insert("offsetof".into(), MacroDef::FunctionUnknown);
        return;
    }
    if name == "TargetConditionals.h" && state.macros.contains_key("__APPLE__") {
        // Every macOS SDK defines these. Clang predefines them only since version 18.
        for (key, value) in [
            ("TARGET_OS_MAC", "1"),
            ("TARGET_OS_OSX", "1"),
            ("TARGET_OS_IPHONE", "0"),
            ("TARGET_OS_IOS", "0"),
            ("TARGET_OS_WATCH", "0"),
            ("TARGET_OS_TV", "0"),
            ("TARGET_OS_SIMULATOR", "0"),
            ("TARGET_OS_EMBEDDED", "0"),
            ("TARGET_OS_UNIX", "0"),
            ("TARGET_OS_WIN32", "0"),
            ("TARGET_IPHONE_SIMULATOR", "0"),
        ] {
            state
                .macros
                .insert(key.into(), MacroDef::Object(value.into()));
            state.uncertain_definitions.remove(key);
        }
    }
    if !matches!(name, "stdint.h" | "limits.h" | "stddef.h") {
        state.add_missing_include(arg);
        return;
    }
    let long64 = matches!(
        state.macros.get("__SIZEOF_LONG__"),
        Some(MacroDef::Object(v)) if v == "8"
    );
    let ptr64 = matches!(
        state.macros.get("__SIZEOF_POINTER__"),
        Some(MacroDef::Object(v)) if v == "8"
    );
    let wchar = match state.macros.get("__WCHAR_MAX__") {
        Some(MacroDef::Object(v)) => v.clone(),
        _ => "2147483647".into(),
    };
    // `__WINT_MIN__` and `__SIG_ATOMIC_MIN__` are newer than the header macros that need them.
    let wint_min = match state.macros.get("__WINT_MAX__") {
        Some(MacroDef::Object(v)) if v == "2147483647" => "(-WINT_MAX-1)",
        Some(MacroDef::Object(v)) if v.ends_with('U') => "0U",
        Some(MacroDef::Object(_)) => "0",
        _ => "__avocet_unknown",
    };
    let char_min = if state.macros.contains_key("__CHAR_UNSIGNED__") {
        "0"
    } else {
        "(-127-1)"
    };
    let values = [
        ("CHAR_BIT", "8"),
        ("SCHAR_MAX", "127"),
        ("SCHAR_MIN", "(-127-1)"),
        ("UCHAR_MAX", "255"),
        ("CHAR_MIN", char_min),
        ("CHAR_MAX", if char_min == "0" { "255" } else { "127" }),
        ("MB_LEN_MAX", "__avocet_unknown"),
        ("SHRT_MAX", "32767"),
        ("SHRT_MIN", "(-32767-1)"),
        ("USHRT_MAX", "65535"),
        ("INT_MAX", "2147483647"),
        ("INT_MIN", "(-2147483647-1)"),
        ("UINT_MAX", "4294967295U"),
        (
            "LONG_MAX",
            if long64 {
                "9223372036854775807L"
            } else {
                "2147483647L"
            },
        ),
        ("LONG_MIN", "(-LONG_MAX-1)"),
        (
            "ULONG_MAX",
            if long64 {
                "18446744073709551615UL"
            } else {
                "4294967295UL"
            },
        ),
        ("LLONG_MAX", "9223372036854775807LL"),
        ("LLONG_MIN", "(-LLONG_MAX-1)"),
        ("ULLONG_MAX", "18446744073709551615ULL"),
        ("INT8_MAX", "127"),
        ("UINT8_MAX", "255"),
        ("INT16_MAX", "32767"),
        ("UINT16_MAX", "65535"),
        ("INT32_MAX", "2147483647"),
        ("UINT32_MAX", "4294967295U"),
        ("INT64_MAX", "9223372036854775807LL"),
        ("UINT64_MAX", "18446744073709551615ULL"),
        ("INT8_MIN", "(-INT8_MAX-1)"),
        ("INT16_MIN", "(-INT16_MAX-1)"),
        ("INT32_MIN", "(-INT32_MAX-1)"),
        ("INT64_MIN", "(-INT64_MAX-1)"),
        ("INTMAX_MAX", "9223372036854775807LL"),
        ("INTMAX_MIN", "(-INTMAX_MAX-1)"),
        ("UINTMAX_MAX", "18446744073709551615ULL"),
        (
            "INTPTR_MAX",
            if ptr64 {
                "9223372036854775807LL"
            } else {
                "2147483647"
            },
        ),
        ("INTPTR_MIN", "(-INTPTR_MAX-1)"),
        (
            "UINTPTR_MAX",
            if ptr64 {
                "18446744073709551615ULL"
            } else {
                "4294967295U"
            },
        ),
        (
            "PTRDIFF_MAX",
            if ptr64 {
                "9223372036854775807LL"
            } else {
                "2147483647"
            },
        ),
        ("PTRDIFF_MIN", "(-PTRDIFF_MAX-1)"),
        (
            "SIZE_MAX",
            if ptr64 {
                "18446744073709551615ULL"
            } else {
                "4294967295U"
            },
        ),
        ("WCHAR_MAX", &wchar),
        (
            "WCHAR_MIN",
            if state.macros.contains_key("__WCHAR_UNSIGNED__") {
                "0"
            } else {
                "(-WCHAR_MAX-1)"
            },
        ),
        ("WINT_MAX", "__WINT_MAX__"),
        ("WINT_MIN", wint_min),
        ("SIG_ATOMIC_MAX", "__SIG_ATOMIC_MAX__"),
        ("SIG_ATOMIC_MIN", "(-SIG_ATOMIC_MAX-1)"),
    ];
    for (key, value) in values {
        let limits = matches!(
            key,
            "CHAR_BIT"
                | "SCHAR_MAX"
                | "SCHAR_MIN"
                | "UCHAR_MAX"
                | "CHAR_MIN"
                | "CHAR_MAX"
                | "MB_LEN_MAX"
                | "SHRT_MAX"
                | "SHRT_MIN"
                | "USHRT_MAX"
                | "INT_MAX"
                | "INT_MIN"
                | "UINT_MAX"
                | "LONG_MAX"
                | "LONG_MIN"
                | "ULONG_MAX"
                | "LLONG_MAX"
                | "LLONG_MIN"
                | "ULLONG_MAX"
        );
        if (name == "limits.h" && limits) || (name == "stdint.h" && !limits) {
            let def = if value == "__avocet_unknown" {
                MacroDef::Unknown
            } else {
                MacroDef::Object(value.into())
            };
            state.macros.insert(key.into(), def);
        }
    }
    if name == "stdint.h" {
        for bits in [8, 16, 32, 64] {
            for family in ["LEAST", "FAST"] {
                for suffix in ["MAX", "MIN"] {
                    let key = format!("INT_{family}{bits}_{suffix}");
                    let def = if family == "LEAST" {
                        MacroDef::Object(format!("INT{bits}_{suffix}"))
                    } else {
                        MacroDef::Unknown
                    };
                    state.macros.insert(key, def);
                }
                state.macros.insert(
                    format!("UINT_{family}{bits}_MAX"),
                    if family == "LEAST" {
                        MacroDef::Object(format!("UINT{bits}_MAX"))
                    } else {
                        MacroDef::Unknown
                    },
                );
            }
        }
    }
}

fn project_header(cleaned: &str, defines: &[String], target: CTarget) -> CHeader {
    let tokens = strip_fn_ptr_conventions(&tokenize(cleaned));
    let mut header = CHeader {
        target,
        ..CHeader::default()
    };
    // Constants first so array bounds (`char name[NAME_LEN]`) resolve; a second pass after the
    // declarations picks up macros that reference enumerators.
    for line in defines {
        process_define(line, &mut header);
    }

    project_decls(&tokens, &mut header);

    for line in defines {
        process_define(line, &mut header);
    }
    header
}

/// Splits `tokens` into top-level declarations at `;` (brace depth 0). Aggregate bodies are
/// parsed into `c_layout` structs / enumerators and replaced by a body marker token.
fn project_decls(tokens: &[Tok], header: &mut CHeader) {
    let mut decl: Vec<Tok> = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        let tok = &tokens[i];
        let cpp = match (tok, tokens.get(i + 1)) {
            (Tok::Ident(s), Some(Tok::Str(lang))) if s == "extern" && lang == "C++" => {
                Some(("extern \"C++\"", i + 2))
            }
            (Tok::Ident(s), _) if s == "namespace" && decl.is_empty() => {
                let open = tokens[i..].iter().position(|t| *t == Tok::Punct('{'));
                Some(("a namespace", open.map_or(tokens.len(), |k| i + k)))
            }
            _ => None,
        };
        if let Some((reason, start)) = cpp {
            // FFI-9: a C++ block or declaration. Its functions are recorded, never callable.
            let end = cpp_block_end(tokens, start);
            let body = if matches!(tokens.get(start), Some(Tok::Punct('{'))) {
                &tokens[start + 1..end.saturating_sub(1).max(start + 1)]
            } else {
                &tokens[start..end]
            };
            let mut inner = CHeader {
                target: header.target,
                ..CHeader::default()
            };
            project_decls(body, &mut inner);
            for name in inner.functions.into_keys() {
                header.cpp_functions.insert(name, reason.to_string());
            }
            header.cpp_functions.extend(inner.cpp_functions);
            i = end;
            continue;
        }
        match tok {
            Tok::Ident(s) if s == "extern" && matches!(tokens.get(i + 1), Some(Tok::Str(_))) => {
                // `extern "C" {` or `extern "C" decl;`
                i += 2;
                if matches!(tokens.get(i), Some(Tok::Punct('{'))) {
                    i += 1;
                }
                continue;
            }
            Tok::Punct('{') => {
                let start = i + 1;
                let mut depth = 1usize;
                i += 1;
                while i < tokens.len() && depth > 0 {
                    match tokens[i] {
                        Tok::Punct('{') => depth += 1,
                        Tok::Punct('}') => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                }
                if depth != 0 {
                    break;
                }
                let body = &tokens[start..i - 1];
                let marker = process_aggregate_body(&decl, body, header);
                decl.push(Tok::Ident(marker));
                continue;
            }
            Tok::Punct('}') => {
                // Closing `extern "C" {` guard.
                decl.clear();
                i += 1;
                continue;
            }
            Tok::Punct(';') => {
                process_decl(&decl, header);
                decl.clear();
            }
            _ => decl.push(tok.clone()),
        }
        i += 1;
    }
}

/// The index after a C++ block that starts at `start`: past its matching `}` when it opens
/// with `{`, otherwise past the single declaration's `;`.
fn cpp_block_end(tokens: &[Tok], start: usize) -> usize {
    let mut depth = 0usize;
    for (k, tok) in tokens.iter().enumerate().skip(start) {
        match tok {
            Tok::Punct('{') => depth += 1,
            Tok::Punct('}') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    // `class X { ... };` and `namespace` blocks end here; a trailing `;` is empty.
                    return k + 1;
                }
            }
            Tok::Punct(';') if depth == 0 => return k + 1,
            _ => {}
        }
    }
    tokens.len()
}

const BODY_MARKER: &str = "__body__";
const ANON_BODY_PREFIX: &str = "__anon_body_";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Tok {
    Ident(String),
    Punct(char),
    Ellipsis,
    Str(String),
    Number(String),
}

/// Removes comments, collects defines and resolves includes at their source positions.
fn scan_source(
    src: &str,
    state: &mut ScanState,
    mut include: impl FnMut(&str, &mut ScanState, &mut String, usize) -> io::Result<()>,
) -> io::Result<(String, Vec<String>)> {
    let lines = logical_lines(src, state.trigraphs);
    let mut out = String::with_capacity(src.len());
    scan_range(&lines, 0, lines.len(), state, &mut out, &mut include, 0)?;
    Ok((out, state.defines.clone()))
}

#[derive(Clone)]
struct ScanLine {
    line: usize,
    text: String,
    directive: Option<String>,
}

fn replace_trigraphs(src: &str) -> Vec<char> {
    let raw: Vec<char> = src.chars().collect();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let trigraph = match raw.get(i..i + 3) {
            Some(['?', '?', '=']) => Some('#'),
            Some(['?', '?', '(']) => Some('['),
            Some(['?', '?', '/']) => Some('\\'),
            Some(['?', '?', ')']) => Some(']'),
            Some(['?', '?', '\'']) => Some('^'),
            Some(['?', '?', '<']) => Some('{'),
            Some(['?', '?', '!']) => Some('|'),
            Some(['?', '?', '>']) => Some('}'),
            Some(['?', '?', '-']) => Some('~'),
            _ => None,
        };
        if let Some(ch) = trigraph {
            out.push(ch);
            i += 3;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    out
}

fn logical_lines(src: &str, trigraphs: bool) -> Vec<ScanLine> {
    let input = if trigraphs {
        replace_trigraphs(src)
    } else {
        src.chars().collect()
    };
    let mut spliced = Vec::new();
    let mut line = 1;
    let mut i = 0;
    while i < input.len() {
        if input[i] == '\\' && input.get(i + 1) == Some(&'\n') {
            line += 1;
            i += 2;
            continue;
        }
        if input[i] == '\\' && input.get(i + 1) == Some(&'\r') && input.get(i + 2) == Some(&'\n') {
            line += 1;
            i += 3;
            continue;
        }
        spliced.push((input[i], line));
        if input[i] == '\n' {
            line += 1;
        }
        i += 1;
    }
    let mut out = Vec::new();
    let mut text = String::new();
    let mut start = 1;
    let mut quote = None;
    let mut i = 0;
    while i < spliced.len() {
        let (c, physical_line) = spliced[i];
        if quote.is_none() && c == '/' && spliced.get(i + 1).is_some_and(|p| p.0 == '*') {
            text.push(' ');
            i += 2;
            while i + 1 < spliced.len() && !(spliced[i].0 == '*' && spliced[i + 1].0 == '/') {
                i += 1;
            }
            i = (i + 2).min(spliced.len());
            continue;
        }
        if quote.is_none() && c == '/' && spliced.get(i + 1).is_some_and(|p| p.0 == '/') {
            text.push(' ');
            i += 2;
            while i < spliced.len() && spliced[i].0 != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '\n' {
            let trimmed = text.trim_start();
            let directive = trimmed
                .strip_prefix('#')
                .or_else(|| trimmed.strip_prefix("%:"))
                .map(|s| s.trim().to_string());
            out.push(ScanLine {
                line: start,
                text: std::mem::take(&mut text),
                directive,
            });
            start = physical_line + 1;
            quote = None;
            i += 1;
            continue;
        }
        text.push(c);
        if quote.is_some() && c == '\\' {
            if let Some((next, _)) = spliced.get(i + 1) {
                text.push(*next);
                i += 1;
            }
        } else if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && (c == '"' || c == '\'') {
            quote = Some(c);
        }
        i += 1;
    }
    if !text.is_empty() {
        let trimmed = text.trim_start();
        let directive = trimmed
            .strip_prefix('#')
            .or_else(|| trimmed.strip_prefix("%:"))
            .map(|s| s.trim().to_string());
        out.push(ScanLine {
            line: start,
            text,
            directive,
        });
    }
    out
}

fn directive_parts(d: &str) -> (&str, &str) {
    let end = d
        .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .unwrap_or(d.len());
    (&d[..end], d[end..].trim())
}

fn scan_range(
    lines: &[ScanLine],
    start: usize,
    end: usize,
    state: &mut ScanState,
    out: &mut String,
    include: &mut impl FnMut(&str, &mut ScanState, &mut String, usize) -> io::Result<()>,
    depth: usize,
) -> io::Result<()> {
    let mut i = start;
    while i < end {
        let Some(d) = &lines[i].directive else {
            out.push_str(&lines[i].text);
            out.push('\n');
            i += 1;
            continue;
        };
        let (kind, arg) = directive_parts(d);
        if matches!(kind, "if" | "ifdef" | "ifndef") {
            let group = i;
            let mut branches: Vec<(Option<String>, usize, usize)> = Vec::new();
            let mut cond = Some(format!("{kind} {arg}"));
            let mut begin = i + 1;
            let mut nesting = 0usize;
            i += 1;
            while i < end {
                if let Some(d) = &lines[i].directive {
                    let (k, a) = directive_parts(d);
                    if matches!(k, "if" | "ifdef" | "ifndef") {
                        nesting += 1;
                    } else if k == "endif" {
                        if nesting == 0 {
                            branches.push((cond, begin, i));
                            break;
                        }
                        nesting -= 1;
                    } else if nesting == 0 && matches!(k, "elif" | "elifdef" | "elifndef" | "else")
                    {
                        branches.push((cond, begin, i));
                        cond = if k == "else" {
                            None
                        } else {
                            Some(format!(
                                "{} {a}",
                                match k {
                                    "elifdef" => "ifdef",
                                    "elifndef" => "ifndef",
                                    _ => "if",
                                }
                            ))
                        };
                        begin = i + 1;
                    }
                }
                i += 1;
            }
            if i == end {
                return Err(io::Error::other(format!(
                    "{}: unterminated C conditional at line {}",
                    state
                        .current_path
                        .as_deref()
                        .unwrap_or(Path::new("<header>"))
                        .display(),
                    lines[group].line
                )));
            }
            let close = i;
            let initial = state.clone();
            let mut can = true;
            let mut unknown = false;
            let mut unknown_condition = None;
            let mut has_else = false;
            let mut candidates = Vec::new();
            for (n, (c, _, _)) in branches.iter().enumerate() {
                let Some(c) = c else {
                    has_else = true;
                    if can {
                        candidates.push(n);
                    }
                    can = false;
                    break;
                };
                match eval_pp_condition(c, &initial) {
                    Some(true) if can => {
                        candidates.push(n);
                        can = false;
                        break;
                    }
                    Some(false) => {}
                    None if can => {
                        candidates.push(n);
                        unknown = true;
                        unknown_condition.get_or_insert_with(|| c.clone());
                    }
                    _ => {}
                }
            }
            if can && !has_else {
                candidates.push(branches.len());
            }
            if unknown {
                let mut results = Vec::new();
                for n in candidates {
                    let mut s = initial.clone();
                    let mut text = String::new();
                    if n < branches.len() {
                        scan_range(
                            lines,
                            branches[n].1,
                            branches[n].2,
                            &mut s,
                            &mut text,
                            include,
                            depth,
                        )?;
                    }
                    results.push((s, text));
                }
                if let Some((chosen, text)) = results.first() {
                    let tokens = tokenize(text);
                    if results
                        .iter()
                        .skip(1)
                        .any(|(s, t)| s != chosen || tokenize(t) != tokens)
                    {
                        let condition = unknown_condition.as_deref().unwrap_or("#else");
                        return Err(io::Error::other(format!(
                            "indeterminate C conditional at line {} ({condition}) has different branch results{}",
                            lines[group].line,
                            initial.missing_includes_note()
                        )));
                    }
                    *state = chosen.clone();
                    out.push_str(text);
                }
            } else if let Some(n) = candidates.first().copied()
                && n < branches.len()
            {
                scan_range(
                    lines,
                    branches[n].1,
                    branches[n].2,
                    state,
                    out,
                    include,
                    depth,
                )?;
            }
            i = close + 1;
            continue;
        }
        if matches!(kind, "elif" | "elifdef" | "elifndef" | "else" | "endif") {
            return Err(io::Error::other(format!(
                "{}: unmatched #{kind} at line {}",
                state
                    .current_path
                    .as_deref()
                    .unwrap_or(Path::new("<header>"))
                    .display(),
                lines[i].line
            )));
        }
        match kind {
            "define" => {
                if let Some((name, value, function)) = parse_macro_definition(arg) {
                    let has_value = !value.is_empty();
                    let def = if function {
                        parse_function_macro_def(value, state.char_unsigned, state.wchar_unsigned)
                    } else {
                        MacroDef::Object(value.to_string())
                    };
                    state.macros.insert(name.into(), def);
                    state.explicitly_undefined.remove(name);
                    state.uncertain_definitions.remove(name);
                    state
                        .defines
                        .retain(|d| d.split_whitespace().next() != Some(name));
                    if !function && has_value {
                        state.defines.push(format!("{name} {value}"));
                    }
                }
            }
            "undef" => {
                let name = arg.split_whitespace().next().unwrap_or("");
                state.macros.remove(name);
                state.explicitly_undefined.insert(name.into());
                state.uncertain_definitions.remove(name);
                state
                    .defines
                    .retain(|d| d.split_whitespace().next() != Some(name));
            }
            "include" => {
                state.include_attempts.insert(arg.to_string());
                include(arg, state, out, depth)?;
            }
            "pragma" if arg == "once" => {
                if let Some(path) = &state.current_path {
                    state.pragma_once.insert(path.clone());
                }
            }
            _ => {}
        }
        i += 1;
    }
    Ok(())
}

fn is_c_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_macro_definition(arg: &str) -> Option<(&str, &str, bool)> {
    let end = arg
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(arg.len());
    let name = &arg[..end];
    let function = arg.as_bytes().get(end) == Some(&b'(');
    let value = arg[end..].trim();
    is_c_ident(name).then_some((name, value, function))
}

fn parse_function_macro_def(tail: &str, char_unsigned: bool, wchar_unsigned: bool) -> MacroDef {
    let Some(rest) = tail.strip_prefix('(') else {
        return MacroDef::FunctionUnknown;
    };
    let Some(close) = rest.find(')') else {
        return MacroDef::FunctionUnknown;
    };
    let params_str = rest[..close].trim();
    let body_str = rest[close + 1..].trim();
    let mut params = Vec::new();
    if !params_str.is_empty() {
        let mut seen = BTreeSet::new();
        for part in params_str.split(',') {
            let p = part.trim();
            if !is_c_ident(p) || p == "__VA_ARGS__" || !seen.insert(p) {
                return MacroDef::FunctionUnknown;
            }
            params.push(p.to_string());
        }
    }
    let body = pp_tokenize(body_str, char_unsigned, wchar_unsigned);
    let unsupported = body.iter().any(|tok| match tok {
        PpTok::Op("#" | "##") | PpTok::Ellipsis => true,
        PpTok::Ident(s) => matches!(s.as_str(), "defined" | "__VA_ARGS__" | "__VA_OPT__"),
        _ => false,
    });
    if unsupported {
        MacroDef::FunctionUnknown
    } else {
        MacroDef::Function { params, body }
    }
}

fn uncertain_predefined(name: &str, state: &ScanState) -> bool {
    !state.explicitly_undefined.contains(name) && state.uncertain_definitions.contains(name)
}

/// Macros by which a compiler names itself and its target. `ScanState::for_triple` defines those
/// of the target, and no header defines the others.
fn identifies_compiler_or_target(name: &str) -> bool {
    matches!(
        name,
        "_WIN32"
            | "_WIN64"
            | "__APPLE__"
            | "__MACH__"
            | "__linux__"
            | "__linux"
            | "__gnu_linux__"
            | "__unix__"
            | "__unix"
            | "__FreeBSD__"
            | "__NetBSD__"
            | "__OpenBSD__"
            | "__wasi__"
            | "__wasm__"
            | "__wasm32__"
            | "__x86_64__"
            | "__x86_64"
            | "__amd64__"
            | "__amd64"
            | "__i386__"
            | "__aarch64__"
            | "__arm64__"
            | "__arm64"
            | "__arm__"
            | "__riscv"
            | "__riscv_xlen"
            | "_M_X64"
            | "_M_AMD64"
            | "_M_IX86"
            | "_M_ARM64"
            | "_MSC_VER"
            | "__GNUC__"
            | "__clang__"
    )
}

fn may_be_defined(name: &str, state: &ScanState) -> bool {
    // C17 6.10.8.3: a C compiler does not define `__cplusplus` and no header may define it.
    name != "__cplusplus"
        && !state.explicitly_undefined.contains(name)
        && (uncertain_predefined(name, state)
            || !state.missing_includes.is_empty() && !identifies_compiler_or_target(name))
}

fn eval_pp_condition(expr: &str, state: &ScanState) -> Option<bool> {
    let text = expr.trim();
    if let Some(rest) = text.strip_prefix("ifdef")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        let name = rest.trim();
        if !is_c_ident(name) {
            return None;
        }
        return if state.macros.contains_key(name) {
            Some(true)
        } else if may_be_defined(name, state) {
            None
        } else {
            Some(false)
        };
    }
    if let Some(rest) = text.strip_prefix("ifndef")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        let name = rest.trim();
        if !is_c_ident(name) {
            return None;
        }
        return if state.macros.contains_key(name) {
            Some(false)
        } else if uncertain_predefined(name, state) {
            None
        } else {
            Some(true)
        };
    }
    let body = if let Some(rest) = text.strip_prefix("if")
        && (rest.is_empty() || rest.starts_with(char::is_whitespace))
    {
        rest
    } else {
        text
    };
    let initial_toks = pp_tokenize(body, state.char_unsigned, state.wchar_unsigned);
    let queue: VecDeque<PpItem> = initial_toks
        .into_iter()
        .map(|t| (t, HideSet::new()))
        .collect();
    let mut steps = 0usize;
    let expanded = expand_pp_stream(queue, state, &mut steps)?;
    let final_toks: Vec<PpTok> = expanded
        .into_iter()
        .map(|(tok, _)| match tok {
            PpTok::Ident(name) if name.starts_with("__avocet_") => PpTok::Ident(name),
            PpTok::Ident(name) => {
                if state.macros.contains_key(&name)
                    || state.zero_if_defined.contains(&name)
                    || !may_be_defined(&name, state)
                {
                    PpTok::Number("0".into())
                } else {
                    PpTok::Ident("__avocet_unknown".into())
                }
            }
            other => other,
        })
        .collect();
    let long_bits = match state.macros.get("__SIZEOF_LONG__") {
        Some(MacroDef::Object(s)) => s.parse::<u8>().unwrap_or(8) * 8,
        _ => 64,
    };
    eval_uncertain_condition(&final_toks, long_bits)
}

type HideSet = BTreeSet<String>;
type PpItem = (PpTok, HideSet);

fn pop_balanced_parens(queue: &mut VecDeque<PpItem>) -> Option<(Vec<Vec<PpItem>>, HideSet)> {
    if !matches!(queue.front(), Some((PpTok::Op("("), _))) {
        return None;
    }
    queue.pop_front();
    let mut args: Vec<Vec<PpItem>> = vec![Vec::new()];
    let mut depth = 0usize;
    loop {
        let (tok, hs) = queue.pop_front()?;
        match tok {
            PpTok::Op("(") => {
                depth += 1;
                args.last_mut().expect("non-empty").push((tok, hs));
            }
            PpTok::Op(")") => {
                if depth == 0 {
                    return Some((args, hs));
                }
                depth -= 1;
                args.last_mut().expect("non-empty").push((tok, hs));
            }
            PpTok::Op(",") if depth == 0 => {
                args.push(Vec::new());
            }
            _ => {
                args.last_mut().expect("non-empty").push((tok, hs));
            }
        }
    }
}

fn extract_angle_header_name(tokens: &[PpTok]) -> Option<String> {
    if tokens.len() < 3
        || tokens.first() != Some(&PpTok::Op("<"))
        || tokens.last() != Some(&PpTok::Op(">"))
    {
        return None;
    }
    let mut name = String::new();
    for tok in &tokens[1..tokens.len() - 1] {
        match tok {
            PpTok::Ident(s) | PpTok::Number(s) => name.push_str(s),
            PpTok::Op(op @ ("/" | "-" | "+")) => name.push_str(op),
            PpTok::Char(c @ ('.' | '\\')) => name.push(*c),
            _ => return None,
        }
    }
    (!name.is_empty()).then_some(name)
}

fn eval_has_include_arg(
    raw_items: Vec<PpItem>,
    state: &ScanState,
    steps: &mut usize,
) -> Option<PpTok> {
    let eval_tokens = |toks: &[PpTok]| -> Option<PpTok> {
        let (name, quoted) = match toks {
            [PpTok::Str(s)] => (s.clone(), true),
            _ => (extract_angle_header_name(toks)?, false),
        };
        let from = if quoted {
            state.current_path.as_deref().and_then(Path::parent)
        } else {
            None
        };
        Some(
            if standard_c_header(&name)
                || resolve_header(&name, from, &state.include_dirs).is_some()
            {
                PpTok::Number("1".into())
            } else {
                PpTok::Ident("__avocet_unknown".into())
            },
        )
    };
    let raw_toks: Vec<PpTok> = raw_items.iter().map(|(t, _)| t.clone()).collect();
    if let Some(res) = eval_tokens(&raw_toks) {
        return Some(res);
    }
    let expanded = expand_pp_stream(raw_items.into(), state, steps)?;
    let exp_toks: Vec<PpTok> = expanded.into_iter().map(|(t, _)| t).collect();
    Some(eval_tokens(&exp_toks).unwrap_or_else(|| PpTok::Ident("__avocet_unknown".into())))
}

fn expand_pp_stream(
    mut queue: VecDeque<PpItem>,
    state: &ScanState,
    steps: &mut usize,
) -> Option<Vec<PpItem>> {
    const MAX_STEPS: usize = 8192;
    const MAX_TOKENS: usize = 4096;
    let mut out: Vec<PpItem> = Vec::new();
    while let Some((tok, call_hs)) = queue.pop_front() {
        *steps += 1;
        if *steps > MAX_STEPS || out.len() > MAX_TOKENS {
            return None;
        }
        let name = match tok {
            PpTok::Ident(name) => name,
            other => {
                out.push((other, call_hs));
                continue;
            }
        };
        if name == "defined" {
            let (target, defined_hs) = match queue.pop_front()? {
                (PpTok::Op("("), _) => {
                    let (PpTok::Ident(n), _) = queue.pop_front()? else {
                        return None;
                    };
                    let (PpTok::Op(")"), close_hs) = queue.pop_front()? else {
                        return None;
                    };
                    (n, close_hs)
                }
                (PpTok::Ident(n), id_hs) => (n, id_hs),
                _ => return None,
            };
            let result = if state.macros.contains_key(&target) {
                PpTok::Number("1".into())
            } else if may_be_defined(&target, state) {
                PpTok::Ident("__avocet_unknown".into())
            } else {
                PpTok::Number("0".into())
            };
            out.push((result, defined_hs));
            continue;
        }
        if name.starts_with("__avocet_") || call_hs.contains(&name) {
            out.push((PpTok::Ident(name), call_hs));
            continue;
        }
        let Some(def) = state.macros.get(&name) else {
            out.push((PpTok::Ident(name), call_hs));
            continue;
        };
        match def {
            MacroDef::Unknown => {
                out.push((PpTok::Ident("__avocet_unknown".into()), call_hs));
            }
            MacroDef::MinVersion(min) => {
                out.push((PpTok::Ident(format!("__avocet_min_{min}")), call_hs));
            }
            MacroDef::Object(body_str) => {
                let body_toks = pp_tokenize(body_str, state.char_unsigned, state.wchar_unsigned);
                if queue.len() + body_toks.len() > MAX_TOKENS {
                    return None;
                }
                let mut next_hs = call_hs;
                next_hs.insert(name);
                for btok in body_toks.into_iter().rev() {
                    queue.push_front((btok, next_hs.clone()));
                }
            }
            MacroDef::BuiltinOp => {
                let (mut args, close_hs) = pop_balanced_parens(&mut queue)?;
                let res = if name == "__has_include" {
                    if args.len() != 1 {
                        return None;
                    }
                    eval_has_include_arg(args.pop().unwrap(), state, steps)?
                } else if name == "__has_attribute" {
                    if args.len() != 1 {
                        return None;
                    }
                    let expanded = expand_pp_stream(args.pop().unwrap().into(), state, steps)?;
                    const ATTRS: &[&str] = &[
                        "aligned",
                        "always_inline",
                        "cold",
                        "deprecated",
                        "hot",
                        "malloc",
                        "noinline",
                        "packed",
                        "pure",
                        "visibility",
                        "warn_unused_result",
                    ];
                    match expanded.as_slice() {
                        [(PpTok::Ident(attr), _)] if ATTRS.contains(&attr.as_str()) => {
                            PpTok::Number("1".into())
                        }
                        _ => PpTok::Ident("__avocet_unknown".into()),
                    }
                } else {
                    PpTok::Ident("__avocet_unknown".into())
                };
                out.push((res, close_hs));
            }
            MacroDef::FunctionUnknown => {
                if matches!(queue.front(), Some((PpTok::Op("("), _))) {
                    let (_, close_hs) = pop_balanced_parens(&mut queue)?;
                    out.push((PpTok::Ident("__avocet_unknown".into()), close_hs));
                } else {
                    out.push((PpTok::Ident(name), call_hs));
                }
            }
            MacroDef::Function { params, body } => {
                if !matches!(queue.front(), Some((PpTok::Op("("), _))) {
                    out.push((PpTok::Ident(name), call_hs));
                    continue;
                }
                let (mut args, close_hs) = pop_balanced_parens(&mut queue)?;
                if params.is_empty() {
                    if args.len() == 1 && args[0].is_empty() {
                        args.clear();
                    } else {
                        return None;
                    }
                } else if args.len() != params.len() {
                    return None;
                }
                let mut expanded_args = Vec::with_capacity(args.len());
                for arg in args {
                    expanded_args.push(expand_pp_stream(arg.into(), state, steps)?);
                }
                let mut base_hs: HideSet = call_hs.intersection(&close_hs).cloned().collect();
                base_hs.insert(name);
                let mut replacement: Vec<PpItem> = Vec::with_capacity(body.len());
                for btok in body {
                    if let PpTok::Ident(id) = btok
                        && let Some(param_idx) = params.iter().position(|p| p == id)
                    {
                        for (atok, ahs) in &expanded_args[param_idx] {
                            let mut hs = ahs.clone();
                            hs.extend(base_hs.iter().cloned());
                            replacement.push((atok.clone(), hs));
                        }
                    } else {
                        replacement.push((btok.clone(), base_hs.clone()));
                    }
                    if replacement.len() > MAX_TOKENS {
                        return None;
                    }
                }
                if queue.len() + replacement.len() > MAX_TOKENS {
                    return None;
                }
                for item in replacement.into_iter().rev() {
                    queue.push_front(item);
                }
            }
        }
    }
    Some(out)
}

fn pp_tokenize(src: &str, char_unsigned: bool, wchar_unsigned: bool) -> Vec<PpTok> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '"' {
            i += 1;
            let start = i;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            out.push(PpTok::Str(
                chars[start..i.min(chars.len())].iter().collect(),
            ));
            i = (i + 1).min(chars.len());
            continue;
        }
        let char_prefix = if c == '\'' {
            Some(0usize)
        } else if matches!(c, 'L' | 'u' | 'U') && chars.get(i + 1) == Some(&'\'') {
            Some(1)
        } else if c == 'u' && chars.get(i + 1) == Some(&'8') && chars.get(i + 2) == Some(&'\'') {
            Some(2)
        } else {
            None
        };
        if let Some(prefix) = char_prefix {
            let kind = if prefix == 0 { '\0' } else { c };
            i += prefix + 1;
            push_pp_char_literal(
                &chars,
                &mut i,
                prefix,
                kind,
                char_unsigned,
                wchar_unsigned,
                &mut out,
            );
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(PpTok::Ident(chars[start..i].iter().collect()));
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let start = i;
            i += 1;
            while i < chars.len() {
                let ch = chars[i];
                if matches!(ch, 'e' | 'E' | 'p' | 'P')
                    && matches!(chars.get(i + 1), Some('+' | '-'))
                {
                    i += 2;
                } else if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
                    i += 1;
                } else {
                    break;
                }
            }
            out.push(PpTok::Number(chars[start..i].iter().collect()));
            continue;
        }
        if chars.get(i..i + 4) == Some(&['%', ':', '%', ':']) {
            out.push(PpTok::Op("##"));
            i += 4;
            continue;
        }
        if chars.get(i..i + 3) == Some(&['.', '.', '.']) {
            out.push(PpTok::Ellipsis);
            i += 3;
            continue;
        }
        if let Some(op) = match chars.get(i..i + 2) {
            Some(['|', '|']) => Some("||"),
            Some(['&', '&']) => Some("&&"),
            Some(['=', '=']) => Some("=="),
            Some(['!', '=']) => Some("!="),
            Some(['<', '=']) => Some("<="),
            Some(['>', '=']) => Some(">="),
            Some(['<', '<']) => Some("<<"),
            Some(['>', '>']) => Some(">>"),
            Some(['#', '#']) => Some("##"),
            Some(['%', ':']) => Some("#"),
            Some(['+', '+']) => Some("++"),
            Some(['-', '-']) => Some("--"),
            _ => None,
        } {
            out.push(PpTok::Op(op));
            i += 2;
            continue;
        }
        if let Some(op) = match c {
            '(' => Some("("),
            ')' => Some(")"),
            ',' => Some(","),
            '?' => Some("?"),
            ':' => Some(":"),
            '|' => Some("|"),
            '^' => Some("^"),
            '&' => Some("&"),
            '<' => Some("<"),
            '>' => Some(">"),
            '+' => Some("+"),
            '-' => Some("-"),
            '*' => Some("*"),
            '/' => Some("/"),
            '%' => Some("%"),
            '!' => Some("!"),
            '~' => Some("~"),
            '=' => Some("="),
            '#' => Some("#"),
            _ => None,
        } {
            out.push(PpTok::Op(op));
        } else {
            out.push(PpTok::Char(c));
        }
        i += 1;
    }
    out
}

fn push_pp_char_literal(
    c: &[char],
    i: &mut usize,
    prefix: usize,
    kind: char,
    char_unsigned: bool,
    wchar_unsigned: bool,
    out: &mut Vec<PpTok>,
) {
    let mut values = Vec::new();
    let mut valid = true;
    while *i < c.len() && c[*i] != '\'' {
        let value = if c[*i] != '\\' {
            let v = c[*i] as u32;
            *i += 1;
            if v > 127 {
                valid = false;
            }
            v
        } else {
            *i += 1;
            if *i >= c.len() {
                valid = false;
                break;
            }
            let esc = c[*i];
            *i += 1;
            match esc {
                '\'' => 39,
                '"' => 34,
                '?' => 63,
                '\\' => 92,
                'a' => 7,
                'b' => 8,
                'f' => 12,
                'n' => 10,
                'r' => 13,
                't' => 9,
                'v' => 11,
                '0'..='7' => {
                    let mut v = esc.to_digit(8).unwrap();
                    let mut count = 1;
                    while count < 3 && *i < c.len() {
                        if let Some(d) = c[*i].to_digit(8) {
                            v = v * 8 + d;
                            *i += 1;
                            count += 1;
                        } else {
                            break;
                        }
                    }
                    v
                }
                'x' => {
                    let mut v = 0u32;
                    let mut count = 0;
                    while *i < c.len() {
                        if let Some(d) = c[*i].to_digit(16) {
                            v = v.wrapping_mul(16).wrapping_add(d);
                            *i += 1;
                            count += 1;
                        } else {
                            break;
                        }
                    }
                    if count == 0 || count > 8 {
                        valid = false;
                    }
                    v
                }
                _ => {
                    valid = false;
                    0
                }
            }
        };
        values.push(value);
    }
    if *i == c.len() {
        valid = false;
    } else {
        *i += 1;
    }
    if values.is_empty() || values.len() > 4 || (prefix > 0 && values.len() != 1) {
        valid = false;
    }
    if !valid {
        out.push(PpTok::Ident("__avocet_unknown".into()));
        return;
    }
    let value = if prefix > 0 {
        let v = values[0];
        if (kind == 'L' && v > 127)
            || (kind == 'U' && v > i32::MAX as u32)
            || prefix == 2
            || (kind == 'u' && prefix == 1 && v > 65535)
        {
            out.push(PpTok::Ident("__avocet_unknown".into()));
            return;
        }
        i64::from(v)
    } else if values.len() == 1 {
        let byte = (values[0] & 255) as u8;
        if char_unsigned {
            i64::from(byte)
        } else {
            i64::from(byte as i8)
        }
    } else {
        let mut v = 0u32;
        for byte in values {
            v = (v << 8) | (byte & 255);
        }
        if char_unsigned {
            i64::from(v)
        } else {
            i64::from(v as i32)
        }
    };
    let unsigned = (prefix == 0 && char_unsigned)
        || (prefix > 0 && (kind == 'u' || kind == 'U' || (kind == 'L' && wchar_unsigned)));
    if value < 0 {
        out.push(PpTok::Op("-"));
        out.push(PpTok::Number(format!(
            "{}{}",
            value.unsigned_abs(),
            if unsigned { "U" } else { "" }
        )));
    } else {
        out.push(PpTok::Number(format!(
            "{value}{}",
            if unsigned { "U" } else { "" }
        )));
    }
}

fn tokenize(src: &str) -> Vec<Tok> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(Tok::Ident(chars[start..i].iter().collect()));
        } else if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '.') {
                i += 1;
            }
            out.push(Tok::Number(chars[start..i].iter().collect()));
        } else if c == '"' {
            i += 1;
            let start = i;
            while i < chars.len() && chars[i] != '"' {
                if chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            out.push(Tok::Str(chars[start..i.min(chars.len())].iter().collect()));
            i += 1;
        } else if c == '\'' {
            // Character literal: keep its value as a number.
            let start = i + 1;
            i += 1;
            while i < chars.len() && chars[i] != '\'' {
                if chars[i] == '\\' {
                    i += 1;
                }
                i += 1;
            }
            let body: String = chars[start..i.min(chars.len())].iter().collect();
            i += 1;
            let value = match body.as_str() {
                "\\0" => 0,
                "\\n" => 10,
                "\\t" => 9,
                s => s.chars().next().map_or(0, |ch| ch as u32),
            };
            out.push(Tok::Number(value.to_string()));
        } else if c == '.' && chars.get(i + 1) == Some(&'.') && chars.get(i + 2) == Some(&'.') {
            i += 3;
            out.push(Tok::Ellipsis);
        } else {
            out.push(Tok::Punct(c));
            i += 1;
        }
    }
    out
}

const SPECIFIER_NOISE: &[&str] = &[
    "extern",
    "static",
    "inline",
    "__inline",
    "__inline__",
    "__forceinline",
    "volatile",
    "restrict",
    "__restrict",
    "register",
    "__cdecl",
    "__stdcall",
    "__fastcall",
    "__extension__",
    "__declspec",
    "__attribute__",
];

fn is_scalar_keyword(s: &str) -> bool {
    matches!(
        s,
        "void"
            | "char"
            | "short"
            | "int"
            | "long"
            | "float"
            | "double"
            | "signed"
            | "unsigned"
            | "_Bool"
            | "bool"
            | "__int8"
            | "__int16"
            | "__int32"
            | "__int64"
    )
}

/// ALL-CAPS identifiers (`SQLITE_API`, `ZEXPORT`) in specifier position are export/calling
/// convention macros and carry no type information.
fn is_macro_noise(s: &str) -> bool {
    s.len() > 1
        && s.chars().any(|c| c.is_ascii_uppercase())
        && s.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Removes the calling convention from function pointer declarators, so `int (CALLBACK *cb)(int)`
/// and `int (__stdcall *cb)(int)` read as `int (*cb)(int)`. The 64-bit targets have one C
/// calling convention, which these names all select; `__vectorcall` differs and is kept, which
/// leaves its function pointers unsupported. The parameter list after the group tells the
/// declarator from a parameter such as `(FILE *f)`.
fn strip_fn_ptr_conventions(tokens: &[Tok]) -> Vec<Tok> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        out.push(tokens[i].clone());
        i += 1;
        if tokens[i - 1] != Tok::Punct('(') {
            continue;
        }
        let names = tokens[i..]
            .iter()
            .take_while(|t| {
                matches!(t, Tok::Ident(s) if is_macro_noise(s)
                    || matches!(s.as_str(), "__cdecl" | "__stdcall" | "__fastcall"))
            })
            .count();
        if names > 0
            && tokens.get(i + names) == Some(&Tok::Punct('*'))
            && matching_paren(tokens, i - 1)
                .is_some_and(|close| tokens.get(close + 1) == Some(&Tok::Punct('(')))
        {
            i += names;
        }
    }
    out
}

/// Removes `__declspec(...)` / `__attribute__((...))` groups, which may contain identifiers
/// that would otherwise be mistaken for types.
fn strip_attribute_groups(decl: &[Tok]) -> Vec<Tok> {
    let mut out = Vec::with_capacity(decl.len());
    let mut i = 0;
    while i < decl.len() {
        if let Tok::Ident(s) = &decl[i]
            && matches!(
                s.as_str(),
                "__declspec" | "__attribute__" | "__asm__" | "__asm" | "__pragma"
            )
            && decl.get(i + 1) == Some(&Tok::Punct('('))
            && let Some(close) = matching_paren(decl, i + 1)
        {
            i = close + 1;
            continue;
        }
        out.push(decl[i].clone());
        i += 1;
    }
    out
}

/// Parses the body of `struct X { ... }` / `enum E { ... }` that follows `prefix`, records
/// the resulting layout or enumerators, and returns the marker token that stands for the
/// body in the enclosing declaration.
fn process_aggregate_body(prefix: &[Tok], body: &[Tok], header: &mut CHeader) -> String {
    let n = prefix.len();
    // Find the aggregate keyword (`struct` / `union` / `enum`) and optional tag.
    let (kw, tag) = match (n.checked_sub(2).and_then(|k| prefix.get(k)), prefix.last()) {
        (Some(Tok::Ident(kw)), Some(Tok::Ident(tag)))
            if matches!(kw.as_str(), "struct" | "union" | "enum") =>
        {
            (kw.clone(), Some(tag.clone()))
        }
        (_, Some(Tok::Ident(kw))) if matches!(kw.as_str(), "struct" | "union" | "enum") => {
            (kw.clone(), None)
        }
        _ => return BODY_MARKER.to_string(), // function body or initializer
    };

    match kw.as_str() {
        "enum" => {
            let mut next = 0i64;
            for group in split_top_level_commas(body) {
                let Some(Tok::Ident(name)) = group.first() else {
                    continue;
                };
                let value = if group.get(1) == Some(&Tok::Punct('=')) {
                    eval_const_tokens(&group[2..], &header.constants).unwrap_or(next)
                } else {
                    next
                };
                header.constants.insert(name.clone(), value);
                next = value.wrapping_add(1);
            }
            if let Some(t) = &tag {
                header.types.insert(format!("enum {t}"));
                header.types.insert(t.clone());
            }
            match tag {
                Some(t) => t,
                None => BODY_MARKER.to_string(),
            }
        }
        "struct" => {
            let fields = parse_struct_fields(body, header);
            let marker = match &tag {
                Some(t) => t.clone(),
                None => format!(
                    "{ANON_BODY_PREFIX}{}",
                    header.structs.len() + header.unsupported_structs.len()
                ),
            };
            header.types.insert(marker.clone());
            match fields.and_then(|fields| {
                compute_layout(&marker, fields, header)
                    .ok_or_else(|| "a member of unknown size".to_string())
            }) {
                Ok(layout) => {
                    header.structs.insert(marker.clone(), layout);
                }
                Err(reason) => {
                    header.unsupported_structs.insert(marker.clone(), reason);
                }
            }
            marker
        }
        _ => {
            // Unions have no field projection yet; keep the tag as an opaque type.
            if let Some(t) = &tag {
                header.types.insert(format!("union {t}"));
            }
            BODY_MARKER.to_string()
        }
    }
}

/// Parses `type a; type *b, c[4];` member declarations. Returns what prevents a layout when
/// the struct uses bitfields, unions, nested aggregates or members the scanner cannot
/// classify.
fn parse_struct_fields(body: &[Tok], header: &CHeader) -> Result<Vec<(String, CType)>, String> {
    let mut fields = Vec::new();
    let mut member: Vec<Tok> = Vec::new();
    let is_union = |toks: &[Tok]| {
        toks.iter()
            .any(|t| matches!(t, Tok::Ident(s) if s == "union"))
    };
    for t in body {
        match t {
            Tok::Punct(':') => return Err("a bitfield".to_string()),
            Tok::Punct('{') | Tok::Punct('}') if is_union(&member) => {
                return Err("a union member".to_string());
            }
            Tok::Punct('{') | Tok::Punct('}') => {
                return Err("a nested struct definition".to_string());
            }
            Tok::Punct(';') => {
                if !member.is_empty() {
                    let decl = strip_attribute_groups(&member);
                    if parse_member_decl(&decl, header, &mut fields).is_none() {
                        return Err(if is_union(&decl) {
                            "a union member".to_string()
                        } else {
                            "a member the header scanner cannot classify".to_string()
                        });
                    }
                }
                member.clear();
            }
            _ => member.push(t.clone()),
        }
    }
    Ok(fields)
}

fn parse_member_decl(decl: &[Tok], header: &CHeader, out: &mut Vec<(String, CType)>) -> Option<()> {
    if decl.contains(&Tok::Punct('(')) {
        // Function-pointer member: `int (*cb)(void*)`.
        let name = decl.windows(3).find_map(|w| match w {
            [Tok::Punct('('), Tok::Punct('*'), Tok::Ident(n)] => Some(n.clone()),
            _ => None,
        })?;
        out.push((name, CType::Unknown("fn_ptr".to_string())));
        return Some(());
    }
    let groups = split_top_level_commas(decl);
    let first = groups.first()?;
    // The base type is everything in the first declarator before its stars / name.
    let before_dims = first
        .iter()
        .position(|t| *t == Tok::Punct('['))
        .unwrap_or(first.len());
    let base_end = first
        .iter()
        .position(|t| *t == Tok::Punct('*'))
        .unwrap_or_else(|| {
            first[..before_dims]
                .iter()
                .rposition(|t| matches!(t, Tok::Ident(_)))
                .unwrap_or(0)
        });
    let base_tokens = &first[..base_end];
    for (gi, group) in groups.iter().enumerate() {
        let declarator: &[Tok] = if gi == 0 { &first[base_end..] } else { group };
        let mut toks: Vec<Tok> = base_tokens.to_vec();
        let mut name = None;
        let mut dims: Vec<u64> = Vec::new();
        let mut j = 0;
        while j < declarator.len() {
            match &declarator[j] {
                Tok::Punct('[') => {
                    let close = declarator[j..]
                        .iter()
                        .position(|t| *t == Tok::Punct(']'))
                        .map(|p| j + p)?;
                    let len = eval_const_tokens(&declarator[j + 1..close], &header.constants)?;
                    dims.push(u64::try_from(len).ok()?);
                    j = close + 1;
                    continue;
                }
                Tok::Ident(s) if s != "const" && !is_macro_noise(s) => name = Some(s.clone()),
                other => toks.push(other.clone()),
            }
            j += 1;
        }
        let mut ty = parse_type_tokens(&toks, header);
        if matches!(ty, CType::Unknown(_)) {
            return None;
        }
        for len in dims.into_iter().rev() {
            ty = CType::Array {
                elem: Box::new(ty),
                len,
            };
        }
        out.push((name?, ty));
    }
    Some(())
}

fn compute_layout(name: &str, fields: Vec<(String, CType)>, header: &CHeader) -> Option<CStruct> {
    let mut offset = 0u64;
    let mut align = 1u64;
    let mut out = Vec::with_capacity(fields.len());
    for (fname, ty) in fields {
        let (size, a) = header.layout_of(&ty)?;
        offset = offset.div_ceil(a) * a;
        out.push(CField {
            name: fname,
            ty,
            offset,
        });
        offset += size;
        align = align.max(a);
    }
    let size = offset.div_ceil(align) * align;
    Some(CStruct {
        name: name.to_string(),
        fields: out,
        size,
        align,
    })
}

fn process_decl(decl: &[Tok], header: &mut CHeader) {
    let decl = strip_attribute_groups(decl);
    let decl = decl.as_slice();
    if decl.is_empty() {
        return;
    }
    // Record aggregate tags.
    for w in decl.windows(2) {
        if let [Tok::Ident(kw), Tok::Ident(name)] = w
            && matches!(kw.as_str(), "struct" | "enum" | "union")
            && name != BODY_MARKER
        {
            header.types.insert(name.clone());
        }
    }
    let is_typedef = matches!(decl.first(), Some(Tok::Ident(s)) if s == "typedef");
    if is_typedef {
        process_typedef(&decl[1..], header);
        return;
    }

    // Function prototype: `<specifiers> <name> ( <params> ) [attrs]`.
    let Some(lparen) = decl.iter().position(|t| *t == Tok::Punct('(')) else {
        return;
    };
    if lparen == 0 || matches!(decl.get(lparen + 1), Some(Tok::Punct('*'))) {
        return; // function-pointer variable or unsupported declarator
    }
    let Tok::Ident(name) = &decl[lparen - 1] else {
        return;
    };
    if is_scalar_keyword(name) || SPECIFIER_NOISE.contains(&name.as_str()) || is_macro_noise(name) {
        return;
    }
    let Some(rparen) = matching_paren(decl, lparen) else {
        return;
    };
    // FFI-9: templates and reference parameters belong to the C++ ABI.
    let cpp = if decl
        .iter()
        .any(|t| matches!(t, Tok::Ident(s) if s == "template"))
    {
        Some("a template")
    } else if decl.contains(&Tok::Punct('&')) {
        Some("a C++ reference")
    } else {
        None
    };
    if let Some(reason) = cpp {
        header
            .cpp_functions
            .insert(name.clone(), reason.to_string());
        return;
    }
    let ret_tokens = &decl[..lparen - 1];
    if ret_tokens.is_empty() {
        return; // K&R implicit int / macro invocation, not an API prototype
    }
    let ret = parse_type_tokens(ret_tokens, header);

    let mut params = Vec::new();
    let mut variadic = false;
    for group in split_top_level_commas(&decl[lparen + 1..rparen]) {
        if group.is_empty() {
            continue;
        }
        if group == [Tok::Ellipsis] {
            variadic = true;
            continue;
        }
        if group.len() == 1 && group[0] == Tok::Ident("void".to_string()) {
            continue;
        }
        params.push(parse_param(&group, header));
    }

    header.functions.insert(
        name.clone(),
        CFnSig {
            name: name.clone(),
            params,
            ret,
            variadic,
        },
    );
}

/// `typedef <type> Name;`, `typedef struct Tag {..} Name, *PName;` or `typedef R (*Name)(...)`.
fn process_typedef(rest: &[Tok], header: &mut CHeader) {
    if let Some(name) = rest.windows(3).find_map(|w| match w {
        [Tok::Punct('('), Tok::Punct('*'), Tok::Ident(n)] => Some(n.clone()),
        _ => None,
    }) {
        header.types.insert(name.clone());
        let ty = parse_fn_ptr(rest, header).unwrap_or_else(|| CType::Unknown("fn_ptr".to_string()));
        header.typedefs.insert(name, ty);
        return;
    }
    if rest.contains(&Tok::Punct('(')) {
        // Function type typedef (`typedef int Fn(void);`): opaque.
        if let Some(Tok::Ident(n)) = rest.iter().rev().find(|t| matches!(t, Tok::Ident(_))) {
            header.types.insert(n.clone());
        }
        return;
    }
    let groups = split_top_level_commas(rest);
    let Some(first) = groups.first() else {
        return;
    };
    // Base type = first declarator without its trailing name.
    let Some(name_pos) = first.iter().rposition(|t| matches!(t, Tok::Ident(_))) else {
        return;
    };
    let base_end = first[..name_pos]
        .iter()
        .position(|t| *t == Tok::Punct('*'))
        .unwrap_or(name_pos);
    let base_tokens: Vec<Tok> = first[..base_end].to_vec();
    for (gi, group) in groups.iter().enumerate() {
        let declarator: &[Tok] = if gi == 0 { &first[base_end..] } else { group };
        let stars = declarator.iter().filter(|t| **t == Tok::Punct('*')).count();
        let Some(Tok::Ident(name)) = declarator.iter().rev().find(|t| matches!(t, Tok::Ident(_)))
        else {
            continue;
        };
        if name == BODY_MARKER {
            continue;
        }
        header.types.insert(name.clone());
        // Anonymous `typedef struct { ... } Name;` takes the typedef name as its tag.
        if let Some(Tok::Ident(marker)) = base_tokens.last()
            && marker.starts_with(ANON_BODY_PREFIX)
            && stars == 0
        {
            if let Some(mut layout) = header.structs.remove(marker) {
                layout.name = name.clone();
                header.structs.insert(name.clone(), layout);
            }
            if let Some(reason) = header.unsupported_structs.remove(marker) {
                header.unsupported_structs.insert(name.clone(), reason);
            }
            continue;
        }
        let mut ty = parse_type_tokens(&base_tokens, header);
        for _ in 0..stars {
            ty = CType::Ptr {
                pointee: Box::new(ty),
                is_const: false,
            };
        }
        let identity = matches!(&ty, CType::Named(n) if n == name);
        if !identity && !matches!(ty, CType::Unknown(_)) {
            header.typedefs.insert(name.clone(), ty);
        }
    }
}

/// `#define NAME <integer constant expression>` (function-like macros are ignored).
fn process_define(line: &str, header: &mut CHeader) {
    let toks = tokenize(line);
    let Some(Tok::Ident(name)) = toks.first() else {
        return;
    };
    // `#define F(x) ...` is function-like only when `(` touches the name.
    let after_name = &line[name.len()..];
    if after_name.starts_with('(') || toks.len() < 2 {
        return;
    }
    if let Some(v) =
        eval_const_tokens_with_long(&toks[1..], &header.constants, header.target.long_bits)
    {
        header.constants.insert(name.clone(), v);
    }
}

/// Evaluates a C integer constant expression (`|`, `^`, `&`, `<<`, `>>`, `+`, `-`, `*`, `/`,
/// `%`, unary `-` / `~` / `!`, parentheses, casts to integer types, known constants).
fn eval_const_tokens(toks: &[Tok], consts: &BTreeMap<String, i64>) -> Option<i64> {
    eval_const_tokens_with_long(toks, consts, 64)
}

fn eval_const_tokens_with_long(
    toks: &[Tok],
    consts: &BTreeMap<String, i64>,
    long_bits: u8,
) -> Option<i64> {
    eval_const_tokens_inner(toks, consts, long_bits, false)
}

fn eval_pp_const_value(toks: &[PpTok], long_bits: u8) -> Option<PpValue> {
    let mut parser = PpParser {
        toks,
        pos: 0,
        long_bits,
    };
    let value = parser.expr(1, true)?;
    (parser.pos == toks.len()).then_some(value)
}

#[derive(Clone, Copy)]
struct PpValue {
    bits: u64,
    unsigned: bool,
}

struct PpParser<'a> {
    toks: &'a [PpTok],
    pos: usize,
    long_bits: u8,
}

impl PpParser<'_> {
    fn eat_op(&mut self, op: &str) -> bool {
        if matches!(self.toks.get(self.pos), Some(PpTok::Op(cur)) if *cur == op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn unary(&mut self, active: bool) -> Option<PpValue> {
        if let Some(PpTok::Op(op @ ("+" | "-" | "!" | "~"))) = self.toks.get(self.pos) {
            let op = *op;
            self.pos += 1;
            let v = self.unary(active)?;
            let bits = if !active {
                0
            } else {
                match op {
                    "+" => v.bits,
                    "-" if v.unsigned => v.bits.wrapping_neg(),
                    "-" => (v.bits as i64).checked_neg()? as u64,
                    "!" => u64::from(v.bits == 0),
                    "~" => !v.bits,
                    _ => return None,
                }
            };
            return Some(PpValue {
                bits,
                unsigned: op != "!" && v.unsigned,
            });
        }
        if self.eat_op("(") {
            let value = self.expr(1, active)?;
            return self.eat_op(")").then_some(value);
        }
        let PpTok::Number(number) = self.toks.get(self.pos)? else {
            return None;
        };
        self.pos += 1;
        Some(PpValue {
            bits: parse_c_int_literal(number)? as u64,
            unsigned: pp_literal_is_unsigned(number, self.long_bits),
        })
    }

    fn operator(&self) -> Option<(&'static str, u8)> {
        let PpTok::Op(op) = self.toks.get(self.pos)? else {
            return None;
        };
        Some(match *op {
            "||" => ("||", 2),
            "&&" => ("&&", 3),
            "|" => ("|", 4),
            "^" => ("^", 5),
            "&" => ("&", 6),
            "==" => ("==", 7),
            "!=" => ("!=", 7),
            "<=" => ("<=", 8),
            ">=" => (">=", 8),
            "<" => ("<", 8),
            ">" => (">", 8),
            "<<" => ("<<", 9),
            ">>" => (">>", 9),
            "+" => ("+", 10),
            "-" => ("-", 10),
            "*" => ("*", 11),
            "/" => ("/", 11),
            "%" => ("%", 11),
            _ => return None,
        })
    }

    fn expr(&mut self, min: u8, active: bool) -> Option<PpValue> {
        let mut lhs = self.unary(active)?;
        loop {
            if min <= 1 && self.eat_op("?") {
                let yes = self.expr(1, active && lhs.bits != 0)?;
                if !self.eat_op(":") {
                    return None;
                }
                let no = self.expr(1, active && lhs.bits == 0)?;
                lhs = PpValue {
                    bits: if lhs.bits != 0 { yes.bits } else { no.bits },
                    unsigned: yes.unsigned || no.unsigned,
                };
                continue;
            }
            let Some((op, precedence)) = self.operator() else {
                break;
            };
            if precedence < min {
                break;
            }
            self.pos += 1;
            let rhs_active =
                active && !((op == "&&" && lhs.bits == 0) || (op == "||" && lhs.bits != 0));
            let rhs = self.expr(precedence + 1, rhs_active)?;
            let unsigned = lhs.unsigned || rhs.unsigned;
            let (a, b) = (lhs.bits, rhs.bits);
            let bits = if !active {
                0
            } else {
                match op {
                    "||" => u64::from(a != 0 || b != 0),
                    "&&" => u64::from(a != 0 && b != 0),
                    "|" => a | b,
                    "^" => a ^ b,
                    "&" => a & b,
                    "==" => u64::from(a == b),
                    "!=" => u64::from(a != b),
                    "<" => u64::from(if unsigned {
                        a < b
                    } else {
                        (a as i64) < (b as i64)
                    }),
                    "<=" => u64::from(if unsigned {
                        a <= b
                    } else {
                        (a as i64) <= (b as i64)
                    }),
                    ">" => u64::from(if unsigned {
                        a > b
                    } else {
                        (a as i64) > (b as i64)
                    }),
                    ">=" => u64::from(if unsigned {
                        a >= b
                    } else {
                        (a as i64) >= (b as i64)
                    }),
                    "<<" => {
                        let n = u32::try_from(b).ok().filter(|n| *n < 64)?;
                        if lhs.unsigned {
                            a.wrapping_shl(n)
                        } else if (a as i64) < 0 {
                            return None;
                        } else {
                            (a as i64).checked_shl(n)? as u64
                        }
                    }
                    ">>" => {
                        let n = u32::try_from(b).ok().filter(|n| *n < 64)?;
                        if lhs.unsigned {
                            a >> n
                        } else {
                            ((a as i64) >> n) as u64
                        }
                    }
                    "+" => {
                        if unsigned {
                            a.wrapping_add(b)
                        } else {
                            (a as i64).checked_add(b as i64)? as u64
                        }
                    }
                    "-" => {
                        if unsigned {
                            a.wrapping_sub(b)
                        } else {
                            (a as i64).checked_sub(b as i64)? as u64
                        }
                    }
                    "*" => {
                        if unsigned {
                            a.wrapping_mul(b)
                        } else {
                            (a as i64).checked_mul(b as i64)? as u64
                        }
                    }
                    "/" => {
                        if unsigned {
                            a.checked_div(b)?
                        } else {
                            (a as i64).checked_div(b as i64)? as u64
                        }
                    }
                    "%" => {
                        if unsigned {
                            a.checked_rem(b)?
                        } else {
                            (a as i64).checked_rem(b as i64)? as u64
                        }
                    }
                    _ => return None,
                }
            };
            let result_unsigned = match op {
                "||" | "&&" | "==" | "!=" | "<" | "<=" | ">" | ">=" => false,
                "<<" | ">>" => lhs.unsigned,
                _ => unsigned,
            };
            lhs = PpValue {
                bits,
                unsigned: result_unsigned,
            };
        }
        Some(lhs)
    }
}

fn matching_pp_paren(toks: &[PpTok], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, t) in toks.iter().enumerate().skip(open) {
        match t {
            PpTok::Op("(") => depth += 1,
            PpTok::Op(")") => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn pp_tok_has_ternary(toks: &[PpTok]) -> bool {
    let mut depth = 0usize;
    for tok in toks {
        match tok {
            PpTok::Op("(") => depth += 1,
            PpTok::Op(")") => depth = depth.saturating_sub(1),
            PpTok::Op("?" | ":") if depth == 0 => return true,
            _ => {}
        }
    }
    false
}

fn split_pp_tok_operator<'a>(toks: &'a [PpTok], op: &str) -> Option<Vec<&'a [PpTok]>> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    for (i, tok) in toks.iter().enumerate() {
        match tok {
            PpTok::Op("(") => depth += 1,
            PpTok::Op(")") => depth = depth.saturating_sub(1),
            PpTok::Op(cur) if depth == 0 && *cur == op => {
                parts.push(&toks[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        None
    } else {
        parts.push(&toks[start..]);
        Some(parts)
    }
}

fn pp_parens_valid(toks: &[PpTok]) -> bool {
    if toks.is_empty() {
        return false;
    }
    let mut depth = 0usize;
    for (i, tok) in toks.iter().enumerate() {
        match tok {
            PpTok::Op("(") => {
                if toks.get(i + 1) == Some(&PpTok::Op(")")) {
                    return false;
                }
                depth += 1;
            }
            PpTok::Op(")") => {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    depth == 0
}

/// Evaluate boolean conditions over unknown values without assuming a compiler version.
fn eval_uncertain_condition(mut toks: &[PpTok], long_bits: u8) -> Option<bool> {
    while toks.first() == Some(&PpTok::Op("("))
        && matching_pp_paren(toks, 0) == Some(toks.len() - 1)
    {
        toks = &toks[1..toks.len() - 1];
    }
    if toks.is_empty() {
        return None;
    }
    if !toks
        .iter()
        .any(|t| matches!(t, PpTok::Ident(n) if n.starts_with("__avocet_")))
    {
        return eval_pp_const_value(toks, long_bits).map(|v| v.bits != 0);
    }
    if pp_tok_has_ternary(toks) {
        return None;
    }
    if let Some(parts) = split_pp_tok_operator(toks, "||") {
        if !parts.iter().copied().all(pp_parens_valid) {
            return None;
        }
        let mut unknown = false;
        for part in parts {
            match eval_uncertain_condition(part, long_bits) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => unknown = true,
            }
        }
        return if unknown { None } else { Some(false) };
    }
    if let Some(parts) = split_pp_tok_operator(toks, "&&") {
        if !parts.iter().copied().all(pp_parens_valid) {
            return None;
        }
        let mut unknown = false;
        for part in parts {
            match eval_uncertain_condition(part, long_bits) {
                Some(false) => return Some(false),
                Some(true) => {}
                None => unknown = true,
            }
        }
        return if unknown { None } else { Some(true) };
    }
    if toks.first() == Some(&PpTok::Op("!"))
        && (toks.len() == 2
            || (toks.get(1) == Some(&PpTok::Op("("))
                && matching_pp_paren(toks, 1) == Some(toks.len() - 1)))
    {
        return eval_uncertain_condition(&toks[1..], long_bits).map(|v| !v);
    }
    let mut depth = 0usize;
    let mut cmp_pos = None;
    for (i, tok) in toks.iter().enumerate() {
        match tok {
            PpTok::Op("(") => depth += 1,
            PpTok::Op(")") => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            PpTok::Op("|" | "^" | "&") if depth == 0 => return None,
            PpTok::Op("<" | "<=" | ">" | ">=" | "==" | "!=") if depth == 0 => {
                if cmp_pos.is_some() {
                    return None;
                }
                cmp_pos = Some(i);
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    if let Some(i) = cmp_pos {
        let PpTok::Op(raw_op) = &toks[i] else {
            return None;
        };
        let raw_op = *raw_op;
        let (left, right) = (&toks[..i], &toks[i + 1..]);
        let bound = |mut part: &[PpTok]| {
            while part.first() == Some(&PpTok::Op("("))
                && matching_pp_paren(part, 0) == Some(part.len() - 1)
            {
                part = &part[1..part.len() - 1];
            }
            match part {
                [PpTok::Ident(n)] => n
                    .strip_prefix("__avocet_min_")
                    .and_then(|s| s.parse::<i64>().ok()),
                _ => None,
            }
        };
        let (min, rhs_val, reverse) = if let Some(min) = bound(left) {
            (min, eval_pp_const_value(right, long_bits)?, false)
        } else {
            (bound(right)?, eval_pp_const_value(left, long_bits)?, true)
        };
        if rhs_val.unsigned && rhs_val.bits > i64::MAX as u64 {
            return None;
        }
        let value = rhs_val.bits as i64;
        let op = match (raw_op, reverse) {
            ("<", false) | (">", true) => "<",
            ("<=", false) | (">=", true) => "<=",
            (">", false) | ("<", true) => ">",
            (">=", false) | ("<=", true) => ">=",
            ("==", _) => "==",
            ("!=", _) => "!=",
            _ => return None,
        };
        return match op {
            "<" if value <= min => Some(false),
            "<=" if value < min => Some(false),
            ">" if value < min => Some(true),
            ">=" if value <= min => Some(true),
            "==" if value < min => Some(false),
            "!=" if value < min => Some(true),
            _ => None,
        };
    }
    match toks {
        [PpTok::Ident(n)]
            if n.strip_prefix("__avocet_min_")
                .and_then(|s| s.parse::<i64>().ok())
                .is_some_and(|v| v > 0) =>
        {
            Some(true)
        }
        _ => None,
    }
}

fn eval_const_tokens_inner(
    toks: &[Tok],
    consts: &BTreeMap<String, i64>,
    long_bits: u8,
    preprocessor: bool,
) -> Option<i64> {
    if let Some((question, colon)) = pp_ternary_bounds(toks) {
        let condition =
            eval_const_tokens_inner(&toks[..question], consts, long_bits, preprocessor)?;
        return eval_const_tokens_inner(
            if condition != 0 {
                &toks[question + 1..colon]
            } else {
                &toks[colon + 1..]
            },
            consts,
            long_bits,
            preprocessor,
        );
    }
    if let Some(parts) = split_pp_operator(toks, '|', '|') {
        for part in parts {
            if eval_const_tokens_inner(part, consts, long_bits, preprocessor)? != 0 {
                return Some(1);
            }
        }
        return Some(0);
    }
    if let Some(parts) = split_pp_operator(toks, '&', '&') {
        for part in parts {
            if eval_const_tokens_inner(part, consts, long_bits, preprocessor)? == 0 {
                return Some(0);
            }
        }
        return Some(1);
    }
    let mut p = ConstParser {
        toks,
        pos: 0,
        consts,
        unsigned_bits: if preprocessor
            && toks
                .iter()
                .any(|t| matches!(t, Tok::Number(n) if pp_literal_is_unsigned(n, long_bits)))
        {
            Some(64)
        } else {
            unsigned_literal_width(toks, long_bits)
        },
        long_bits,
        preprocessor,
    };
    let v = p.bit_or()?;
    (p.pos == toks.len()).then_some(v)
}

fn pp_ternary_bounds(toks: &[Tok]) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    let mut question = None;
    let mut nested = 0usize;
    for (i, tok) in toks.iter().enumerate() {
        match tok {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => depth = depth.saturating_sub(1),
            Tok::Punct('?') if depth == 0 => {
                if question.is_none() {
                    question = Some(i);
                } else {
                    nested += 1;
                }
            }
            Tok::Punct(':') if depth == 0 => {
                if nested == 0 {
                    return question.map(|q| (q, i));
                } else {
                    nested -= 1;
                }
            }
            _ => {}
        }
    }
    None
}

fn split_pp_operator(toks: &[Tok], op: char, repeated: char) -> Option<Vec<&[Tok]>> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0;
    let mut i = 0;
    while i + 1 < toks.len() {
        match toks[i] {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => depth -= 1,
            _ => {}
        }
        if depth == 0 && toks[i] == Tok::Punct(op) && toks[i + 1] == Tok::Punct(repeated) {
            parts.push(&toks[start..i]);
            start = i + 2;
            i += 2;
        } else {
            i += 1;
        }
    }
    if parts.is_empty() {
        None
    } else {
        parts.push(&toks[start..]);
        Some(parts)
    }
}

fn pp_mask(bits: u8) -> u64 {
    if bits >= 64 {
        u64::MAX
    } else {
        (1u64 << bits) - 1
    }
}

fn pp_literal_is_unsigned(text: &str, _long_bits: u8) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains('u') {
        return true;
    }
    let digits = lower.trim_end_matches(['l', 'u']);
    let is_non_decimal = digits.starts_with("0x")
        || digits.starts_with("0b")
        || (digits.starts_with('0') && digits.len() > 1);
    if !is_non_decimal {
        return false;
    }
    let value = parse_c_int_literal(text).unwrap_or(0) as u64;
    value > i64::MAX as u64
}

fn unsigned_literal_width(toks: &[Tok], long_bits: u8) -> Option<u8> {
    toks.iter()
        .filter_map(|t| match t {
            Tok::Number(n) if n.contains(['u', 'U']) => {
                let lower = n.to_ascii_lowercase();
                if lower.contains("ll") {
                    Some(64)
                } else if lower.contains('l') {
                    Some(long_bits)
                } else {
                    let value = parse_c_int_literal(n)? as u64;
                    Some(if value <= u32::MAX as u64 { 32 } else { 64 })
                }
            }
            _ => None,
        })
        .max()
}

struct ConstParser<'a> {
    toks: &'a [Tok],
    pos: usize,
    consts: &'a BTreeMap<String, i64>,
    unsigned_bits: Option<u8>,
    long_bits: u8,
    preprocessor: bool,
}

impl ConstParser<'_> {
    fn unsigned(&self) -> bool {
        self.unsigned_bits.is_some()
    }
    fn wrap_unsigned(&self, value: i64) -> i64 {
        match self.unsigned_bits {
            Some(32) => (value as u32) as i64,
            Some(_) => value,
            None => value,
        }
    }
}

impl ConstParser<'_> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(&Tok::Punct(c)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    /// Two-character operators (`<<`, `>>`) arrive as two punct tokens.
    fn eat2(&mut self, c: char) -> bool {
        if self.peek() == Some(&Tok::Punct(c))
            && self.toks.get(self.pos + 1) == Some(&Tok::Punct(c))
        {
            self.pos += 2;
            true
        } else {
            false
        }
    }

    fn bit_or(&mut self) -> Option<i64> {
        let mut v = self.bit_xor()?;
        while self.peek() == Some(&Tok::Punct('|'))
            && self.toks.get(self.pos + 1) != Some(&Tok::Punct('|'))
        {
            self.pos += 1;
            v |= self.bit_xor()?;
        }
        Some(v)
    }

    fn bit_xor(&mut self) -> Option<i64> {
        let mut v = self.bit_and()?;
        while self.eat('^') {
            v ^= self.bit_and()?;
        }
        Some(v)
    }

    fn bit_and(&mut self) -> Option<i64> {
        let mut v = self.equality()?;
        while self.peek() == Some(&Tok::Punct('&'))
            && self.toks.get(self.pos + 1) != Some(&Tok::Punct('&'))
        {
            self.pos += 1;
            v &= self.equality()?;
        }
        Some(v)
    }

    fn shift(&mut self) -> Option<i64> {
        let mut v = self.add()?;
        loop {
            if self.eat2('<') {
                let rhs = u32::try_from(self.add()?).ok()?;
                v = if self.unsigned() {
                    self.wrap_unsigned((v as u64).wrapping_shl(rhs) as i64)
                } else {
                    v.checked_shl(rhs)?
                };
            } else if self.eat2('>') {
                let rhs = u32::try_from(self.add()?).ok()?;
                v = if self.unsigned() {
                    self.wrap_unsigned(((v as u64) >> rhs) as i64)
                } else {
                    v.checked_shr(rhs)?
                };
            } else {
                return Some(v);
            }
        }
    }

    fn relational(&mut self) -> Option<i64> {
        let mut v = self.shift()?;
        loop {
            let op = if self.peek() == Some(&Tok::Punct('<'))
                && self.toks.get(self.pos + 1) == Some(&Tok::Punct('='))
            {
                self.pos += 2;
                Some("<=")
            } else if self.peek() == Some(&Tok::Punct('>'))
                && self.toks.get(self.pos + 1) == Some(&Tok::Punct('='))
            {
                self.pos += 2;
                Some(">=")
            } else if self.eat('<') {
                Some("<")
            } else if self.eat('>') {
                Some(">")
            } else {
                None
            };
            let Some(op) = op else {
                return Some(v);
            };
            let rhs = self.shift()?;
            let (a, b) = if let Some(bits) = self.unsigned_bits {
                ((v as u64) & pp_mask(bits), (rhs as u64) & pp_mask(bits))
            } else {
                (v as u64, rhs as u64)
            };
            let result = if self.unsigned() {
                match op {
                    "<" => a < b,
                    "<=" => a <= b,
                    ">" => a > b,
                    _ => a >= b,
                }
            } else {
                let (a, b) = (a as i64, b as i64);
                match op {
                    "<" => a < b,
                    "<=" => a <= b,
                    ">" => a > b,
                    _ => a >= b,
                }
            };
            v = i64::from(result);
        }
    }

    fn equality(&mut self) -> Option<i64> {
        let mut v = self.relational()?;
        loop {
            let not_eq = self.peek() == Some(&Tok::Punct('!'))
                && self.toks.get(self.pos + 1) == Some(&Tok::Punct('='));
            let eq = !not_eq
                && self.peek() == Some(&Tok::Punct('='))
                && self.toks.get(self.pos + 1) == Some(&Tok::Punct('='));
            if !not_eq && !eq {
                return Some(v);
            }
            self.pos += 2;
            let rhs = self.relational()?;
            let equal = if let Some(bits) = self.unsigned_bits {
                ((v as u64) & pp_mask(bits)) == ((rhs as u64) & pp_mask(bits))
            } else {
                v == rhs
            };
            v = i64::from(equal != not_eq);
        }
    }

    fn add(&mut self) -> Option<i64> {
        let mut v = self.mul()?;
        loop {
            if self.eat('+') {
                let rhs = self.mul()?;
                v = if self.unsigned() {
                    self.wrap_unsigned(v.wrapping_add(rhs))
                } else {
                    v.checked_add(rhs)?
                };
            } else if self.eat('-') {
                let rhs = self.mul()?;
                v = if self.unsigned() {
                    self.wrap_unsigned(v.wrapping_sub(rhs))
                } else {
                    v.checked_sub(rhs)?
                };
            } else {
                return Some(v);
            }
        }
    }

    fn mul(&mut self) -> Option<i64> {
        let mut v = self.unary()?;
        loop {
            if self.eat('*') {
                let rhs = self.unary()?;
                v = if self.unsigned() {
                    self.wrap_unsigned(v.wrapping_mul(rhs))
                } else {
                    v.checked_mul(rhs)?
                };
            } else if self.eat('/') {
                let rhs = self.unary()?;
                if rhs == 0 {
                    return None;
                }
                v = if self.unsigned() {
                    self.wrap_unsigned(((v as u64) / (rhs as u64)) as i64)
                } else {
                    v.checked_div(rhs)?
                };
            } else if self.eat('%') {
                let rhs = self.unary()?;
                if rhs == 0 {
                    return None;
                }
                v = if self.unsigned() {
                    self.wrap_unsigned(((v as u64) % (rhs as u64)) as i64)
                } else {
                    v.checked_rem(rhs)?
                };
            } else {
                return Some(v);
            }
        }
    }

    fn unary(&mut self) -> Option<i64> {
        if self.eat('-') {
            let v = self.unary()?;
            return Some(if self.unsigned() {
                self.wrap_unsigned(v.wrapping_neg())
            } else {
                v.checked_neg()?
            });
        }
        if self.eat('+') {
            return self.unary();
        }
        if self.eat('~') {
            let value = !self.unary()?;
            return Some(if self.unsigned() {
                self.wrap_unsigned(value)
            } else {
                value
            });
        }
        if self.eat('!') {
            return Some(i64::from(self.unary()? == 0));
        }
        self.primary()
    }

    fn primary(&mut self) -> Option<i64> {
        match self.peek()?.clone() {
            Tok::Number(text) => {
                self.pos += 1;
                let value = parse_c_int_literal(&text)?;
                Some(
                    self.unsigned_bits
                        .map_or(value, |_| self.wrap_unsigned(value)),
                )
            }
            Tok::Ident(name) => {
                self.pos += 1;
                self.consts.get(&name).copied()
            }
            Tok::Punct('(') => {
                self.pos += 1;
                // Cast: `(int)x`, `(unsigned long)(x)`, `(sqlite3_int64)1`.
                let save = self.pos;
                let mut is_cast = false;
                while let Some(Tok::Ident(w)) = self.peek() {
                    if is_scalar_keyword(w) || w.ends_with("_t") || w == "const" {
                        is_cast = true;
                        self.pos += 1;
                    } else {
                        is_cast = false;
                        break;
                    }
                }
                if is_cast && self.eat(')') {
                    return self.unary();
                }
                self.pos = save;
                let close = matching_paren(self.toks, save - 1)?;
                let v = eval_const_tokens_inner(
                    &self.toks[save..close],
                    self.consts,
                    self.long_bits,
                    self.preprocessor,
                )?;
                self.pos = close;
                self.eat(')').then_some(v)
            }
            _ => None,
        }
    }
}

fn parse_c_int_literal(text: &str) -> Option<i64> {
    if text.is_empty() || !text.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let digits_end = text
        .rfind(|c: char| !matches!(c, 'u' | 'U' | 'l' | 'L'))
        .map_or(0, |idx| idx + 1);
    let (digits, suffix) = text.split_at(digits_end);
    if digits.is_empty()
        || !matches!(
            suffix,
            "" | "u"
                | "U"
                | "l"
                | "L"
                | "ll"
                | "LL"
                | "ul"
                | "uL"
                | "Ul"
                | "UL"
                | "lu"
                | "lU"
                | "Lu"
                | "LU"
                | "ull"
                | "uLL"
                | "Ull"
                | "ULL"
                | "llu"
                | "llU"
                | "LLu"
                | "LLU"
        )
    {
        return None;
    }
    let is_unsigned = suffix.contains(['u', 'U']);
    if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        return u64::from_str_radix(hex, 16).ok().map(|v| v as i64);
    }
    if let Some(binary) = digits
        .strip_prefix("0b")
        .or_else(|| digits.strip_prefix("0B"))
    {
        return u64::from_str_radix(binary, 2).ok().map(|v| v as i64);
    }
    if digits.len() > 1 && digits.starts_with('0') && digits.chars().all(|c| c.is_ascii_digit()) {
        return u64::from_str_radix(&digits[1..], 8).ok().map(|v| v as i64);
    }
    digits.parse::<i64>().ok().or_else(|| {
        is_unsigned
            .then(|| digits.parse::<u64>().ok().map(|v| v as i64))
            .flatten()
    })
}

fn matching_paren(toks: &[Tok], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, t) in toks.iter().enumerate().skip(open) {
        match t {
            Tok::Punct('(') => depth += 1,
            Tok::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_commas(toks: &[Tok]) -> Vec<Vec<Tok>> {
    let mut groups = vec![Vec::new()];
    let mut depth = 0usize;
    for t in toks {
        match t {
            Tok::Punct('(') | Tok::Punct('[') => depth += 1,
            Tok::Punct(')') | Tok::Punct(']') => depth = depth.saturating_sub(1),
            Tok::Punct(',') if depth == 0 => {
                groups.push(Vec::new());
                continue;
            }
            _ => {}
        }
        groups.last_mut().expect("non-empty").push(t.clone());
    }
    groups
}

/// `R (*name)(P...)`, the name optional: the function pointer type, or `None` for a declarator
/// the scanner cannot classify (a pointer to a function pointer, a function returning one).
fn parse_fn_ptr(group: &[Tok], header: &CHeader) -> Option<CType> {
    let star = group
        .windows(2)
        .position(|w| w == [Tok::Punct('('), Tok::Punct('*')])?;
    let mut close = star + 2;
    if matches!(group.get(close), Some(Tok::Ident(_))) {
        close += 1;
    }
    if group.get(close) != Some(&Tok::Punct(')'))
        || group.get(close + 1) != Some(&Tok::Punct('('))
        || matching_paren(group, close + 1) != Some(group.len() - 1)
    {
        return None;
    }
    let ret = parse_type_tokens(&group[..star], header);
    let mut params = Vec::new();
    let mut variadic = false;
    for param in split_top_level_commas(&group[close + 2..group.len() - 1]) {
        if param.is_empty() {
            continue;
        }
        if param == [Tok::Ellipsis] {
            variadic = true;
            continue;
        }
        if param.len() == 1 && param[0] == Tok::Ident("void".to_string()) {
            continue;
        }
        params.push(parse_param(&param, header).ty);
    }
    Some(CType::Fn(Box::new(CFnPtr {
        params,
        ret,
        variadic,
        user_data: None,
        context: None,
    })))
}

fn parse_param(group: &[Tok], header: &CHeader) -> CParam {
    let group = strip_attribute_groups(group);
    if group.contains(&Tok::Punct('(')) {
        // Function-pointer parameter: `int (*cb)(void*, int)`.
        let name = group.windows(3).find_map(|w| match w {
            [Tok::Punct('('), Tok::Punct('*'), Tok::Ident(n)] => Some(n.clone()),
            _ => None,
        });
        let ty =
            parse_fn_ptr(&group, header).unwrap_or_else(|| CType::Unknown("fn_ptr".to_string()));
        return CParam { name, ty };
    }
    // Arrays decay to pointers: `char buf[]` / `int v[4]`.
    let mut toks: Vec<Tok> = Vec::with_capacity(group.len());
    let mut array_dims = 0;
    let mut in_brackets = false;
    for t in &group {
        match t {
            Tok::Punct('[') => {
                in_brackets = true;
                array_dims += 1;
            }
            Tok::Punct(']') => in_brackets = false,
            _ if in_brackets => {}
            _ => toks.push(t.clone()),
        }
    }
    // The trailing identifier is the parameter name when something type-like precedes it.
    let mut name = None;
    if toks.len() >= 2
        && let Some(Tok::Ident(last)) = toks.last()
        && !is_scalar_keyword(last)
        && last != "const"
        && !is_macro_noise(last)
    {
        name = Some(last.clone());
        toks.pop();
    }
    let mut ty = parse_type_tokens(&toks, header);
    for _ in 0..array_dims {
        ty = CType::Ptr {
            pointee: Box::new(ty),
            is_const: false,
        };
    }
    CParam { name, ty }
}

fn parse_type_tokens(toks: &[Tok], header: &CHeader) -> CType {
    let mut base_words: Vec<String> = Vec::new();
    let mut ptr_depth = 0usize;
    let mut const_before_star = false;
    let mut tag: Option<String> = None;
    let mut iter = toks.iter().peekable();
    while let Some(t) = iter.next() {
        match t {
            Tok::Punct('*') => ptr_depth += 1,
            Tok::Ident(s) if s == "const" => {
                if ptr_depth == 0 {
                    const_before_star = true;
                }
            }
            Tok::Ident(s) if matches!(s.as_str(), "struct" | "enum" | "union") => {
                if let Some(Tok::Ident(n)) = iter.next() {
                    tag = Some(match s.as_str() {
                        "union" => format!("union {n}"),
                        "enum" => format!("enum {n}"),
                        _ => n.clone(),
                    });
                }
            }
            Tok::Ident(s) if SPECIFIER_NOISE.contains(&s.as_str()) => {}
            Tok::Ident(s) if is_scalar_keyword(s) => base_words.push(s.clone()),
            Tok::Ident(s) if is_macro_noise(s) && !header.types.contains(s) => {}
            Tok::Ident(s) if tag.is_none() && base_words.is_empty() => tag = Some(s.clone()),
            Tok::Ident(_) => {}
            _ => {}
        }
    }

    let base = if let Some(name) = tag {
        if name.starts_with("union ") {
            CType::Unknown(name)
        } else if name.starts_with("enum ") {
            CType::Int {
                bits: 32,
                signed: true,
            }
        } else {
            resolve_named(&name, header)
        }
    } else {
        scalar_from_words(&base_words, header.target)
    };

    let mut ty = base;
    for level in 0..ptr_depth {
        ty = CType::Ptr {
            pointee: Box::new(ty),
            is_const: level == 0 && const_before_star,
        };
    }
    ty
}

/// Resolves a type name through well-known `<stdint.h>` names and the header's typedefs.
fn resolve_named(name: &str, header: &CHeader) -> CType {
    if let Some(t) = typedef_scalar(name, header.target) {
        return t;
    }
    if header.types.contains(&format!("enum {name}")) {
        return CType::Int {
            bits: 32,
            signed: true,
        };
    }
    match header.typedefs.get(name) {
        Some(t) => t.clone(),
        None => CType::Named(name.to_string()),
    }
}

fn scalar_from_words(words: &[String], target: CTarget) -> CType {
    let has = |w: &str| words.iter().any(|x| x == w);
    let longs = words.iter().filter(|w| *w == "long").count();
    let unsigned = has("unsigned");
    if words.is_empty() {
        return CType::Unknown("<empty>".to_string());
    }
    if has("void") {
        return CType::Void;
    }
    if has("_Bool") || has("bool") {
        return CType::Bool;
    }
    if has("float") {
        return CType::Float;
    }
    if has("double") {
        return CType::Double;
    }
    if has("char") || has("__int8") {
        return CType::Char {
            signed: if unsigned {
                Some(false)
            } else if has("signed") || has("__int8") {
                Some(true)
            } else {
                None
            },
        };
    }
    let bits = if has("short") || has("__int16") {
        16
    } else if has("__int64") || longs >= 2 {
        64
    } else if longs == 1 {
        // LP64 (`long` = 64-bit) on Linux/macOS, LLP64 (`long` = 32-bit) on Windows, per the
        // target data model rather than the host.
        target.long_bits
    } else {
        32
    };
    CType::Int {
        bits,
        signed: !unsigned,
    }
}

fn typedef_scalar(name: &str, target: CTarget) -> Option<CType> {
    let int = |bits: u8, signed: bool| Some(CType::Int { bits, signed });
    let pw = target.pointer_bits;
    match name {
        "int8_t" => int(8, true),
        "uint8_t" => int(8, false),
        "int16_t" => int(16, true),
        "uint16_t" => int(16, false),
        "int32_t" => int(32, true),
        "uint32_t" => int(32, false),
        "int64_t" => int(64, true),
        "uint64_t" => int(64, false),
        "ssize_t" | "intptr_t" | "ptrdiff_t" => int(pw, true),
        "size_t" | "uintptr_t" => int(pw, false),
        "off_t" => int(64, true),
        "bool" | "_Bool" => Some(CType::Bool),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn predefined_integer_macros_match_clang_dump() {
        use std::process::{Command, Stdio};
        let mut candidates = Vec::new();
        if let Ok(path) = std::env::var("AVOCET_LLVM_CLANG") {
            candidates.push(path);
        }
        candidates.push("clang".into());
        if cfg!(windows) {
            candidates.push("C:/Program Files/LLVM/bin/clang.exe".into());
        }
        let Some(clang) = candidates.into_iter().find(|path| {
            Command::new(path)
                .arg("--version")
                .output()
                .is_ok_and(|o| o.status.success())
        }) else {
            assert!(
                std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
                "clang is required"
            );
            return;
        };
        let mut differences = Vec::new();
        for triple in [
            "x86_64-pc-windows-msvc",
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "aarch64-apple-darwin",
            "riscv64gc-unknown-linux-gnu",
        ] {
            let output = Command::new(&clang)
                .args([
                    "-target",
                    &triple.replace("riscv64gc", "riscv64"),
                    "-std=c17",
                    "-dM",
                    "-E",
                    "-x",
                    "c",
                    "-",
                ])
                .stdin(Stdio::null())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let mut clang_state = ScanState::for_triple(Some(triple));
            clang_state.macros.clear();
            for line in String::from_utf8(output.stdout).unwrap().lines() {
                if let Some(rest) = line.strip_prefix("#define ") {
                    let (head, value) = rest.split_once(' ').unwrap_or((rest, ""));
                    let name = head.split('(').next().unwrap();
                    let def = if head.contains('(') {
                        MacroDef::FunctionUnknown
                    } else {
                        MacroDef::Object(value.into())
                    };
                    clang_state.macros.insert(name.into(), def);
                }
            }
            let ours = ScanState::for_triple(Some(triple));
            for line in include_str!("clang_predefined.txt").lines() {
                let mut fields = line.splitn(4, '\t');
                if fields.next() != Some(triple) {
                    continue;
                }
                let name = fields.next().unwrap();
                let kind = fields.next().unwrap();
                if matches!(kind, "P" | "p") {
                    assert!(
                        ours.uncertain_definitions.contains(name),
                        "{triple}: {name}"
                    );
                } else {
                    assert!(ours.macros.contains_key(name), "{triple}: missing {name}");
                    assert_eq!(
                        eval_pp_condition(&format!("ifdef {name}"), &ours),
                        Some(true),
                        "{triple}: {name}"
                    );
                }
            }
            for name in clang_state.macros.keys() {
                let integer_family = [
                    "__INT",
                    "__UINT",
                    "__SIG_ATOMIC",
                    "__WCHAR",
                    "__WINT",
                    "__PTRDIFF",
                    "__SIZE",
                    "__SHRT",
                    "__SCHAR",
                    "__LONG",
                    "__LLONG",
                    "__POINTER",
                    "__BOOL",
                ]
                .iter()
                .any(|prefix| name.starts_with(prefix));
                let relevant = (integer_family
                    && (name.ends_with("_MAX__")
                        || name.ends_with("_MIN__")
                        || name.ends_with("_WIDTH__")))
                    || name.starts_with("__SIZEOF_");
                if relevant
                    && !ours.macros.contains_key(name)
                    && !ours.uncertain_definitions.contains(name)
                {
                    differences.push(format!(
                        "{triple}: missing {name}={:?}",
                        clang_state.macros[name]
                    ));
                }
            }
            for (name, def) in &ours.macros {
                let MacroDef::Object(value) = def else {
                    continue;
                };
                if !clang_state.macros.contains_key(name) {
                    differences.push(format!("{triple}: {name} absent from clang"));
                } else if value.is_empty() {
                    if clang_state.macros.get(name) != Some(&MacroDef::Object(String::new())) {
                        differences.push(format!(
                            "{triple}: {name} is empty but clang has {:?}",
                            clang_state.macros[name]
                        ));
                    }
                } else if eval_pp_condition(&format!("if ({name}) == ({value})"), &clang_state)
                    != Some(true)
                {
                    differences.push(format!(
                        "{triple}: {name}={value} differs from clang {:?}",
                        clang_state.macros[name]
                    ));
                }
            }
        }
        assert!(differences.is_empty(), "{}", differences.join("\n"));
    }

    const SQLITE_STUB: &str = r#"
/* Minimal sqlite3.h API surface */
#ifndef SQLITE3_H
#define SQLITE3_H
#ifdef __cplusplus
extern "C" {
#endif
#define SQLITE_API
#define SQLITE_OK           0   /* Successful result */
#define SQLITE_ERROR        1   /* Generic error */
#define SQLITE_IOERR       10
#define SQLITE_ROW         100  /* sqlite3_step() has another row ready */
#define SQLITE_DONE        101
#define SQLITE_IOERR_READ  (SQLITE_IOERR | (1<<8))
#define SQLITE_TRANSIENT   ((sqlite3_destructor_type)-1)
#define SQLITE_MAX(a, b) ((a) > (b) ? (a) : (b))
typedef struct sqlite3 sqlite3;
typedef struct sqlite3_stmt sqlite3_stmt;
typedef long long int sqlite_int64;
typedef sqlite_int64 sqlite3_int64;
typedef void (*sqlite3_destructor_type)(void*);
SQLITE_API const char *sqlite3_libversion(void);
SQLITE_API int sqlite3_open(
  const char *filename,   /* Database filename (UTF-8) */
  sqlite3 **ppDb          /* OUT: SQLite db handle */
);
SQLITE_API int sqlite3_close(sqlite3*);
SQLITE_API int sqlite3_exec(sqlite3*, const char *sql, int (*callback)(void*,int,char**,char**), void *, char **errmsg);
SQLITE_API sqlite3_int64 sqlite3_last_insert_rowid(sqlite3*);
int printf(const char *fmt, ...);
void *malloc(size_t size);
void free(void *ptr);
unsigned long long counter(unsigned char buf[16]);
#ifdef __cplusplus
}
#endif
#endif
"#;

    #[test]
    fn scans_sqlite_prototypes_and_opaque_handles() {
        let h = parse_c_header(SQLITE_STUB);
        assert!(h.types.contains("sqlite3"));
        assert!(h.types.contains("sqlite3_stmt"));

        let ver = h.function("sqlite3_libversion").unwrap();
        assert!(ver.params.is_empty());
        assert_eq!(
            ver.ret,
            CType::Ptr {
                pointee: Box::new(CType::Char { signed: None }),
                is_const: true
            }
        );

        let open = h.function("sqlite3_open").unwrap();
        assert_eq!(
            open.ret,
            CType::Int {
                bits: 32,
                signed: true
            }
        );
        assert_eq!(open.params.len(), 2);
        assert_eq!(open.params[0].name.as_deref(), Some("filename"));
        assert_eq!(open.params[1].name.as_deref(), Some("ppDb"));
        assert_eq!(
            open.params[1].ty,
            CType::Ptr {
                pointee: Box::new(CType::Ptr {
                    pointee: Box::new(CType::Named("sqlite3".to_string())),
                    is_const: false
                }),
                is_const: false
            }
        );
        assert_eq!(
            open.to_c_string(),
            "int32_t sqlite3_open(const char* filename, sqlite3** ppDb)"
        );

        let close = h.function("sqlite3_close").unwrap();
        assert_eq!(close.params[0].name, None);
        assert!(close.params[0].ty.is_pointer());

        let exec = h.function("sqlite3_exec").unwrap();
        assert_eq!(exec.params.len(), 5);
        assert_eq!(
            exec.params[2].ty.to_c_string(),
            "int32_t (*)(void*, int32_t, char**, char**)"
        );
        assert_eq!(exec.params[2].name.as_deref(), Some("callback"));
        // FFI-7: the `void *` after the callback passes the user data, which the callback
        // receives in its first parameter.
        assert_eq!(
            exec.callback_binding(2, None),
            Ok(CallbackBinding {
                param: 2,
                context: 3,
                user_data: 0
            })
        );
    }

    #[test]
    fn reads_function_pointers_with_a_calling_convention() {
        // The Windows SDK's SQLite writes `SQLITE_CALLBACK` where other systems write nothing;
        // both headers must give a call the same arguments.
        let h = parse_c_header(
            r#"typedef int (SQLITE_CALLBACK *row_fn)(void*, int);
int run(int (SQLITE_CALLBACK *callback)(void*, int), void *ud, char **err);
int run_typedef(row_fn callback, void *ud);
int run_keyword(int (__stdcall *)(void*, int), void *ud);
int run_vector(int (__vectorcall *callback)(void*, int), void *ud);
int read_file(FILE *f);
typedef struct hooks { int id; void (CALLBACK *done)(void*); } hooks;
"#,
        );
        for f in ["run", "run_typedef", "run_keyword"] {
            let sig = h.function(f).unwrap();
            assert_eq!(
                sig.params[0].ty.to_c_string(),
                "int32_t (*)(void*, int32_t)",
                "{f}"
            );
            assert_eq!(sig.callback_context(0), Some(1), "{f}");
        }
        let run = h.function("run").unwrap();
        assert_eq!(run.params[0].name.as_deref(), Some("callback"));
        let vector = h.function("run_vector").unwrap();
        assert_eq!(vector.params[0].ty, CType::Unknown("fn_ptr".to_string()));
        assert_eq!(
            h.function("read_file").unwrap().params[0].name.as_deref(),
            Some("f")
        );
        assert_eq!(h.structs["hooks"].size, 16);
    }

    #[test]
    fn records_cpp_declarations_apart_from_c_functions() {
        let h = parse_c_header(
            r#"namespace ui { int scoped(int x); namespace inner { int deep(void); } }
int by_ref(int &x);
extern "C++" { int cpp_block(int x); }
extern "C++" int cpp_one(int x);
template <typename T> T ident(T x);
extern "C" { int plain(int x); }
int after(int x);"#,
        );
        let reason = |name: &str| h.cpp_functions.get(name).map(String::as_str);
        assert_eq!(reason("scoped"), Some("a namespace"));
        assert_eq!(reason("deep"), Some("a namespace"));
        assert_eq!(reason("by_ref"), Some("a C++ reference"));
        assert_eq!(reason("cpp_block"), Some("extern \"C++\""));
        assert_eq!(reason("cpp_one"), Some("extern \"C++\""));
        assert_eq!(reason("ident"), Some("a template"));
        let c: Vec<&str> = h.functions.keys().map(String::as_str).collect();
        assert_eq!(c, ["after", "plain"]);
    }

    #[test]
    fn binds_callback_user_data_before_or_after_and_first_or_last() {
        let h = parse_c_header(
            "typedef int32_t (*fd_cb)(int32_t x, void *ud);
             void after(fd_cb cb, void *ud);
             void before(void *ud, int32_t (*cb)(void *ud, int32_t x));
             void both(void (*cb)(void *a, int32_t n, void *b), void *ud);
             void lonely(void (*cb)(int32_t n), void *ud);
             void nocontext(int32_t (*cb)(void *ud, int32_t x), int32_t n);",
        );
        let bind = |f: &str, explicit| {
            h.function(f)
                .unwrap()
                .callback_binding(
                    h.function(f)
                        .unwrap()
                        .params
                        .iter()
                        .position(|p| matches!(p.ty, CType::Fn(_)))
                        .unwrap(),
                    explicit,
                )
                .map(|b| (b.param, b.context, b.user_data))
        };
        assert_eq!(bind("after", None), Ok((0, 1, 1)));
        assert_eq!(bind("before", None), Ok((1, 0, 0)));
        assert!(bind("both", None).unwrap_err().contains("user_data: 2"));
        assert_eq!(bind("both", Some(2)), Ok((0, 1, 2)));
        assert!(
            bind("both", Some(1))
                .unwrap_err()
                .contains("is not a 'void *'")
        );
        assert!(
            bind("lonely", None)
                .unwrap_err()
                .contains("no first or last 'void *'")
        );
        assert!(
            bind("nocontext", None)
                .unwrap_err()
                .contains("no 'void *' user-data parameter")
        );
    }

    #[test]
    fn resolves_typedef_chains_and_define_constants() {
        let h = parse_c_header(SQLITE_STUB);
        assert_eq!(
            h.function("sqlite3_last_insert_rowid").unwrap().ret,
            CType::Int {
                bits: 64,
                signed: true
            }
        );
        assert_eq!(h.constant("SQLITE_OK"), Some(0));
        assert_eq!(h.constant("SQLITE_ROW"), Some(100));
        assert_eq!(h.constant("SQLITE_DONE"), Some(101));
        assert_eq!(h.constant("SQLITE_IOERR_READ"), Some(10 | (1 << 8)));
        // Function-like macros, empty macros and non-integer casts are not constants.
        assert_eq!(h.constant("SQLITE_MAX"), None);
        assert_eq!(h.constant("SQLITE_API"), None);
        assert_eq!(h.constant("SQLITE_TRANSIENT"), None);
        assert_eq!(
            h.typedefs
                .get("sqlite3_destructor_type")
                .map(CType::to_c_string),
            Some("void (*)(void*)".to_string())
        );
        assert!(!h.typedefs.contains_key("sqlite3"), "identity typedef");
    }

    #[test]
    fn conditionals_choose_target_constants_layout_and_declarations() {
        let constants = parse_c_header_for_triple(
            "#ifdef _WIN32\n#define PLATFORM 1\n#else\n#define PLATFORM 2\n#endif\n#if 0\n#define HIDDEN 9\n#endif\n",
            "x86_64-pc-windows-msvc",
        );
        assert_eq!(constants.constant("PLATFORM"), Some(1));
        assert_eq!(constants.constant("HIDDEN"), None);
        let linux = parse_c_header_for_triple(
            "#ifdef _WIN32\ntypedef struct { int32_t a; int32_t b; } S;\n#else\ntypedef struct { int64_t pad; int32_t a; int32_t b; } S;\n#endif\n",
            "x86_64-unknown-linux-gnu",
        );
        assert_eq!(linux.struct_layout("S").unwrap().fields[1].offset, 8);
        let windows = parse_c_header_for_triple(
            "#ifdef _WIN32\ntypedef struct { int32_t a; int32_t b; } S;\n#else\ntypedef struct { int64_t pad; int32_t a; int32_t b; } S;\n#endif\n",
            "x86_64-pc-windows-msvc",
        );
        assert_eq!(windows.struct_layout("S").unwrap().fields[0].offset, 0);
        let declarations = parse_c_header_for_triple(
            "#ifdef __cplusplus\ntypedef enum : int32_t {\n#else\ntypedef enum {\n#endif\n K_CPU = 1 } Kind;\ntypedef struct { int32_t ndim; } T;\nint32_t rank(const T *t);\n",
            "x86_64-unknown-linux-gnu",
        );
        assert!(declarations.types.contains("Kind"));
        assert!(declarations.function("rank").is_some());
    }

    #[test]
    fn c_integer_conditions_short_circuit_and_convert_unsigned_operands() {
        let h = parse_c_header_for_triple(
            "#if 1 || (1 / 0)\n#define SHORT_OR 1\n#endif\n#if 0 && (1 / 0)\n#define SHORT_AND 1\n#endif\n#if -1 < 1U\n#define SIGNED_COMPARE 1\n#else\n#define UNSIGNED_COMPARE 1\n#endif\n#if NOT_DEFINED == 0\n#define UNDEFINED_IS_ZERO 1\n#endif\n#if (0xffffffffU + 1U) > 0\n#define UINTMAX_PROMOTION 1\n#endif\n#if 0\n#define ELIF_WRONG 1\n#elif 2 + 3 * 4 == 14\n#define ELIF_SELECTED 1\n#else\n#define ELIF_OTHER 1\n#endif\n",
            "x86_64-unknown-linux-gnu",
        );
        assert_eq!(h.constant("SHORT_OR"), Some(1));
        assert_eq!(h.constant("SHORT_AND"), None);
        assert_eq!(h.constant("SIGNED_COMPARE"), None);
        assert_eq!(h.constant("UNSIGNED_COMPARE"), Some(1));
        assert_eq!(h.constant("UNDEFINED_IS_ZERO"), Some(1));
        assert_eq!(h.constant("UINTMAX_PROMOTION"), Some(1));
        assert_eq!(h.constant("ELIF_SELECTED"), Some(1));
        assert_eq!(h.constant("ELIF_WRONG"), None);
    }

    #[test]
    fn equal_unknown_conditional_candidates_are_merged() {
        let h = parse_c_header_for_triple(
            "#if 1 / 0\n#define SAME 7\n#else\n#define SAME 7\n#endif\nint32_t after(void);\n",
            "x86_64-unknown-linux-gnu",
        );
        assert_eq!(h.constant("SAME"), Some(7));
        assert!(h.function("after").is_some());
    }

    #[test]
    fn unequal_unknown_candidates_report_file_line_and_condition() {
        let dir = std::env::temp_dir().join(format!("avocet_ffi_unknown_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let header = dir.join("unknown.h");
        std::fs::write(
            &header,
            "#if 1 / 0\nint32_t left(void);\n#else\nint32_t right(void);\n#endif\n",
        )
        .unwrap();
        let error = load_c_header_for(&header, &[], Some("x86_64-unknown-linux-gnu"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("unknown.h") && error.contains("line 1") && error.contains("1 / 0"),
            "{error}"
        );
        let parsed = parse_c_header_for_triple(
            "#if 1 / 0\nint a(void);\n#else\nint b(void);\n#endif\n",
            "x86_64-unknown-linux-gnu",
        );
        assert!(
            parsed
                .scan_error
                .as_deref()
                .is_some_and(|e| e.contains("different branch results"))
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unknown_conditions_compare_macro_and_include_visit_state() {
        let dir =
            std::env::temp_dir().join(format!("avocet_ffi_unknown_state_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join("root.h");
        std::fs::write(
            &root,
            "#if 1 / 0\n#define PICK 1\n#else\n#define PICK 2\n#endif\n",
        )
        .unwrap();
        assert!(load_c_header_for(&root, &[], None).is_err());
        std::fs::write(
            dir.join("a.h"),
            "#pragma once\ntypedef struct { int32_t x; } Shared;\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("b.h"),
            "#pragma once\ntypedef struct { int32_t x; } Shared;\n",
        )
        .unwrap();
        std::fs::write(
            &root,
            "#if 1 / 0\n#include \"a.h\"\n#else\n#include \"b.h\"\n#endif\n",
        )
        .unwrap();
        let error = load_c_header_for(&root, &[], None).unwrap_err().to_string();
        assert!(error.contains("different branch results"), "{error}");
        std::fs::write(&root, "#if 1 / 0\n#define ONLY_ACTIVE 1\n#endif\n").unwrap();
        assert!(load_c_header_for(&root, &[], None).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn includes_share_macro_undef_guard_and_pragma_once_state() {
        let dir =
            std::env::temp_dir().join(format!("avocet_ffi_scan_state_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join("root.h");
        std::fs::write(&root, "#include \"guard.h\"\n#include \"guard.h\"\n#include \"once.h\"\n#include \"once.h\"\n#if MODE == 2\nint32_t after(void);\n#endif\n").unwrap();
        std::fs::write(dir.join("guard.h"), "#ifndef GUARD_H\n#define GUARD_H\n#define MODE 1\n#undef MODE\n#define MODE 2\ntypedef struct { int32_t field; } Guarded;\n#endif\n").unwrap();
        std::fs::write(
            dir.join("once.h"),
            "#pragma once\ntypedef struct { int32_t field; } Onced;\n",
        )
        .unwrap();
        let header = load_c_header_for(&root, &[], Some("x86_64-unknown-linux-gnu")).unwrap();
        assert!(header.types.contains("Guarded") && header.types.contains("Onced"));
        assert!(header.function("after").is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn has_include_and_has_attribute_are_condition_operators() {
        let dir = std::env::temp_dir().join(format!("avocet_ffi_has_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join("root.h");
        std::fs::write(dir.join("present.h"), "#define PRESENT 1\n").unwrap();
        std::fs::write(&root, "#if __has_include(\"present.h\") && __has_attribute(packed)\n#define FOUND 1\n#else\n#define FOUND 2\n#endif\n").unwrap();
        let header = load_c_header_for(&root, &[], Some("x86_64-unknown-linux-gnu")).unwrap();
        assert_eq!(header.constant("FOUND"), Some(1));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn projects_real_dlpack_header_and_following_declaration() {
        let source = include_str!("../tests/fixtures/dlpack.h");
        let mut state = ScanState::for_triple(Some("x86_64-unknown-linux-gnu"));
        let (cleaned, defines) = scan_source(source, &mut state, |_, _, _, _| Ok(())).unwrap();
        let mut h = project_header(&cleaned, &defines, CTarget::LP64);
        process_decl(&tokenize("int32_t avocet_after_dlpack(void)"), &mut h);
        assert!(h.types.contains("DLTensor"));
        assert!(h.function("avocet_after_dlpack").is_some());
        let tensor = h.struct_layout("DLTensor").expect("DLTensor layout");
        assert!(tensor.size >= 32);
        assert_eq!(h.constant("DLPACK_MAJOR_VERSION"), Some(1));
    }

    #[test]
    fn scans_libc_variadic_void_ptr_and_arrays() {
        let h = parse_c_header(SQLITE_STUB);
        assert!(h.function("printf").unwrap().variadic);
        let malloc = h.function("malloc").unwrap();
        assert!(malloc.ret.is_pointer());
        assert_eq!(
            malloc.params[0].ty,
            CType::Int {
                bits: 64,
                signed: false
            }
        );
        assert_eq!(h.function("free").unwrap().ret, CType::Void);
        let counter = h.function("counter").unwrap();
        assert_eq!(
            counter.ret,
            CType::Int {
                bits: 64,
                signed: false
            }
        );
        assert_eq!(
            counter.params[0].ty,
            CType::Ptr {
                pointee: Box::new(CType::Char {
                    signed: Some(false)
                }),
                is_const: false
            }
        );
    }

    const LAYOUT_HDR: &str = r#"
#define NAME_LEN 16
typedef struct point { int x; int y; } point;
typedef struct {
    char tag;
    double weight;
    const char *label, *note;
    unsigned char name[NAME_LEN];
    struct point origin;
    long counter;
    int (*on_change)(void *ctx);
} record_t;
struct flags { unsigned a : 1; unsigned b : 3; };
enum color { RED, GREEN = 5, BLUE };
typedef enum color color_t;
color_t paint(record_t *r, enum color c);
"#;

    #[test]
    fn computes_c_layout_struct_offsets_per_target() {
        let h = parse_c_header_for(LAYOUT_HDR, CTarget::LP64);
        let p = h.struct_layout("point").unwrap();
        assert_eq!((p.size, p.align), (8, 4));
        assert_eq!(p.field("y").unwrap().offset, 4);

        let r = h.struct_layout("record_t").unwrap();
        let off = |n: &str| r.field(n).unwrap().offset;
        assert_eq!(off("tag"), 0);
        assert_eq!(off("weight"), 8);
        assert_eq!(off("label"), 16);
        assert_eq!(off("note"), 24);
        assert_eq!(off("name"), 32);
        assert_eq!(off("origin"), 48);
        assert_eq!(off("counter"), 56);
        assert_eq!(off("on_change"), 64);
        assert_eq!((r.size, r.align), (72, 8));
        assert_eq!(
            r.field("name").unwrap().ty,
            CType::Array {
                elem: Box::new(CType::Char {
                    signed: Some(false)
                }),
                len: 16
            }
        );

        // LLP64: `long` shrinks to 4 bytes; the function pointer stays 8-aligned.
        let w = parse_c_header_for(LAYOUT_HDR, CTarget::LLP64);
        let rw = w.struct_layout("record_t").unwrap();
        assert_eq!(rw.field("counter").unwrap().offset, 56);
        assert_eq!(rw.field("on_change").unwrap().offset, 64);
        assert_eq!(rw.size, 72);
        // ILP32 (wasm32): 4-byte pointers.
        let i = parse_c_header_for(LAYOUT_HDR, CTarget::ILP32);
        let ri = i.struct_layout("record_t").unwrap();
        assert_eq!(ri.field("note").unwrap().offset, 20);

        // Bitfield structs keep an opaque name but no layout.
        assert!(h.types.contains("flags"));
        assert!(h.struct_layout("flags").is_none());

        // Enumerators become constants and enum types project as `int`.
        assert_eq!(h.constant("RED"), Some(0));
        assert_eq!(h.constant("GREEN"), Some(5));
        assert_eq!(h.constant("BLUE"), Some(6));
        let paint = h.function("paint").unwrap();
        assert_eq!(
            paint.ret,
            CType::Int {
                bits: 32,
                signed: true
            }
        );
        assert_eq!(
            paint.params[1].ty,
            CType::Int {
                bits: 32,
                signed: true
            }
        );
    }

    #[test]
    fn target_triples_select_data_models() {
        assert_eq!(
            CTarget::from_triple("x86_64-pc-windows-msvc"),
            CTarget::LLP64
        );
        assert_eq!(
            CTarget::from_triple("aarch64-unknown-linux-gnu"),
            CTarget::LP64
        );
        assert_eq!(CTarget::from_triple("aarch64-apple-darwin"), CTarget::LP64);
        assert_eq!(CTarget::from_triple("wasm32-wasip2"), CTarget::ILP32);
        let long_hdr = "long f(unsigned long x);";
        let lp = parse_c_header_for(long_hdr, CTarget::LP64);
        let llp = parse_c_header_for(long_hdr, CTarget::LLP64);
        assert_eq!(
            lp.function("f").unwrap().ret,
            CType::Int {
                bits: 64,
                signed: true
            }
        );
        assert_eq!(
            llp.function("f").unwrap().ret,
            CType::Int {
                bits: 32,
                signed: true
            }
        );
    }

    #[test]
    fn default_link_library_skips_libc() {
        assert_eq!(
            default_link_library("sqlite3.h").as_deref(),
            Some("sqlite3")
        );
        assert_eq!(
            default_link_library("winsqlite/winsqlite3.h").as_deref(),
            Some("winsqlite3")
        );
        assert_eq!(default_link_library("zlib.h").as_deref(), Some("z"));
        assert_eq!(default_link_library("stdio.h"), None);
        assert_eq!(default_link_library("string.h"), None);
    }

    /// Real-world robustness: the Windows SDK ships the full amalgamation header as
    /// `winsqlite/winsqlite3.h` (14k lines, `SQLITE_API` / `SQLITE_APICALL` macros).
    #[test]
    fn scans_real_windows_sdk_sqlite_header_when_present() {
        let Some(path) = windows_sdk_sqlite_header() else {
            return;
        };
        let version = path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .unwrap();
        let include_dirs = [
            version.join("shared"),
            version.join("um"),
            version.join("ucrt"),
        ];
        let h = load_c_header_for(&path, &include_dirs, Some("x86_64-pc-windows-msvc")).unwrap();
        for f in [
            "sqlite3_libversion",
            "sqlite3_open",
            "sqlite3_close",
            "sqlite3_exec",
            "sqlite3_prepare_v2",
            "sqlite3_step",
            "sqlite3_column_int",
            "sqlite3_column_text",
            "sqlite3_finalize",
            "sqlite3_errmsg",
        ] {
            assert!(h.function(f).is_some(), "missing {f}");
        }
        assert!(h.functions.len() > 200, "{} functions", h.functions.len());
        let prep = h.function("sqlite3_prepare_v2").unwrap();
        assert_eq!(prep.params.len(), 5);
        assert_eq!(
            h.function("sqlite3_column_int64").unwrap().ret,
            CType::Int {
                bits: 64,
                signed: true
            }
        );
        assert_eq!(h.constant("SQLITE_OK"), Some(0));
        assert_eq!(h.constant("SQLITE_ROW"), Some(100));
        assert_eq!(h.constant("SQLITE_DONE"), Some(101));
        assert_eq!(h.constant("SQLITE_IOERR_READ"), Some(10 | (1 << 8)));
    }

    pub(crate) fn windows_sdk_sqlite_header() -> Option<PathBuf> {
        let root = Path::new(r"C:\Program Files (x86)\Windows Kits\10\Include");
        let mut versions: Vec<PathBuf> = std::fs::read_dir(root)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        versions.sort();
        versions
            .into_iter()
            .rev()
            .map(|v| v.join("um").join("winsqlite").join("winsqlite3.h"))
            .find(|p| p.is_file())
    }

    #[test]
    fn resolves_header_relative_to_source_dir() {
        let dir = std::env::temp_dir().join(format!("avocet_ffi_hdr_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("mylib.h"), "int mylib_add(int a, int b);").unwrap();
        let found = resolve_header("mylib.h", Some(&dir), &[]).unwrap();
        assert_eq!(found, dir.join("mylib.h"));
        assert!(resolve_header("does_not_exist_41.h", Some(&dir), &[]).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn projects_transitive_include_constants_and_types() {
        let dir = std::env::temp_dir().join(format!("avocet_ffi_includes_{}", std::process::id()));
        let includes = dir.join("include");
        fs::create_dir_all(&includes).unwrap();
        let root = dir.join("api.h");
        fs::write(
            &root,
            "#include \"types.h\"\nint use_item(FfiItem *item);\n",
        )
        .unwrap();
        fs::write(
            dir.join("types.h"),
            "#include \"api.h\"\n#include <sizes.h>\ntypedef struct { char bytes[ITEM_LEN]; } FfiItem;",
        )
        .unwrap();
        fs::write(includes.join("sizes.h"), "#define ITEM_LEN 9\n").unwrap();
        fs::write(dir.join("sizes.h"), "#define ITEM_LEN 3\n").unwrap();

        let header = load_c_header(&root, &[includes]).unwrap();
        assert_eq!(header.constant("ITEM_LEN"), Some(9));
        assert_eq!(header.structs["FfiItem"].size, 9);
        assert_eq!(
            header.function("use_item").unwrap().params[0]
                .ty
                .to_c_string(),
            "FfiItem*"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
