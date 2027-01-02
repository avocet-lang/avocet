//! Which built-in implementation each `extern` declaration of `stdlib/std` has (RFC-0026).
//!
//! A backend finds an implementation only through this table, so a declaration without an entry
//! does not build and an implementation without a declaration is not public. Signatures are not
//! repeated here: `cargo xtask std verify-bindings` derives the calling convention from the
//! declaration and compares it with the runtime's own table.
//!
//! Every runtime function borrows its arguments and returns a value that the caller owns.

use std::collections::HashMap;
use std::sync::LazyLock;

/// What a call of a linked function runs in native code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Implementation {
    /// The function with this symbol in the runtime ABI table.
    Runtime(&'static str),
    /// Code that the compiler generates for the call, by its types.
    Intrinsic,
}

/// Arguments that the compiler passes after the declared ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HiddenArgument {
    /// The number of the element type of a `Tensor<T>`.
    TensorElement,
}

/// What a binding implements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Api {
    /// The `extern fn` with the binding's own name.
    Function,
    /// A method of a built-in type, which the built-in method catalog declares.
    Method {
        receiver: &'static str,
        method: &'static str,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Binding {
    /// The qualified name that calls carry in HIR and MIR.
    pub name: &'static str,
    pub api: Api,
    pub native: Implementation,
    /// Whether WASI components support it.
    pub wasi: bool,
    pub hidden: &'static [HiddenArgument],
}

const fn runtime(name: &'static str, symbol: &'static str, wasi: bool) -> Binding {
    Binding {
        name,
        api: Api::Function,
        native: Implementation::Runtime(symbol),
        wasi,
        hidden: &[],
    }
}

const fn intrinsic(name: &'static str, wasi: bool) -> Binding {
    Binding {
        name,
        api: Api::Function,
        native: Implementation::Intrinsic,
        wasi,
        hidden: &[],
    }
}

const fn method(
    name: &'static str,
    receiver: &'static str,
    method: &'static str,
    symbol: &'static str,
) -> Binding {
    Binding {
        name,
        api: Api::Method { receiver, method },
        native: Implementation::Runtime(symbol),
        wasi: false,
        hidden: &[],
    }
}

const fn tensor_constructor(name: &'static str, symbol: &'static str) -> Binding {
    Binding {
        name,
        api: Api::Function,
        native: Implementation::Runtime(symbol),
        wasi: false,
        hidden: &[HiddenArgument::TensorElement],
    }
}

const WASI: bool = true;
const NATIVE_ONLY: bool = false;

pub const BINDINGS: &[Binding] = &[
    runtime("std.db.sqlite", "avocet_db_sqlite", NATIVE_ONLY),
    runtime("std.db.postgres", "avocet_db_postgres", NATIVE_ONLY),
    runtime("std.env.args", "avocet_env_args", NATIVE_ONLY),
    runtime("std.env.var", "avocet_env_var", NATIVE_ONLY),
    runtime("std.fs.read_bytes", "avocet_fs_read_bytes", WASI),
    runtime("std.fs.write_bytes", "avocet_fs_write_bytes", WASI),
    runtime("std.fs.read_text", "avocet_fs_read_text", WASI),
    runtime(
        "std.fs.read_text_async",
        "avocet_fs_read_text_async",
        NATIVE_ONLY,
    ),
    runtime("std.fs.read_lines", "avocet_fs_read_lines", WASI),
    runtime("std.fs.write_text", "avocet_fs_write_text", WASI),
    runtime(
        "std.fs.write_text_async",
        "avocet_fs_write_text_async",
        NATIVE_ONLY,
    ),
    runtime("std.fs.write_new", "avocet_fs_write_new", WASI),
    runtime("std.fs.append_text", "avocet_fs_append_text", WASI),
    runtime("std.fs.exists", "avocet_fs_exists", WASI),
    runtime("std.fs.is_file", "avocet_fs_is_file", WASI),
    runtime("std.fs.is_dir", "avocet_fs_is_dir", WASI),
    runtime("std.fs.create_dir", "avocet_fs_create_dir", WASI),
    runtime("std.fs.list_dir", "avocet_fs_list_dir", WASI),
    runtime("std.fs.file_size", "avocet_fs_file_size", WASI),
    runtime("std.fs.modified_ms", "avocet_fs_modified_ms", WASI),
    runtime("std.fs.copy", "avocet_fs_copy", WASI),
    runtime("std.fs.rename", "avocet_fs_rename", WASI),
    runtime("std.fs.rename_new", "avocet_fs_rename_new", WASI),
    runtime("std.fs.remove_file", "avocet_fs_remove_file", WASI),
    runtime("std.fs.remove_dir", "avocet_fs_remove_dir", WASI),
    runtime("std.fs.remove_dir_all", "avocet_fs_remove_dir_all", WASI),
    runtime("std.fs.temp_dir", "avocet_fs_temp_dir", WASI),
    runtime("std.fs.current_dir", "avocet_fs_current_dir", WASI),
    runtime("std.http.get_text", "avocet_http_get_text", NATIVE_ONLY),
    intrinsic("std.http.get_json", NATIVE_ONLY),
    runtime("std.http.request", "avocet_http_request", NATIVE_ONLY),
    runtime(
        "std.http.request_with_options",
        "avocet_http_request_with_options",
        NATIVE_ONLY,
    ),
    runtime("std.http.listen", "avocet_http_listen", NATIVE_ONLY),
    runtime("std.http.listen_tls", "avocet_http_listen_tls", NATIVE_ONLY),
    runtime("std.http.accept", "avocet_http_accept", NATIVE_ONLY),
    runtime("std.http.address", "avocet_http_address", NATIVE_ONLY),
    runtime("std.http.method", "avocet_http_method", NATIVE_ONLY),
    runtime("std.http.target", "avocet_http_target", NATIVE_ONLY),
    runtime("std.http.body", "avocet_http_body", NATIVE_ONLY),
    runtime("std.http.protocol", "avocet_http_protocol", NATIVE_ONLY),
    runtime("std.http.respond", "avocet_http_respond", NATIVE_ONLY),
    runtime(
        "std.http.respond_with_content_type",
        "avocet_http_respond_with_content_type",
        NATIVE_ONLY,
    ),
    runtime(
        "std.http.request_bytes",
        "avocet_http_request_bytes",
        NATIVE_ONLY,
    ),
    runtime(
        "std.http.request_bytes_with_options",
        "avocet_http_request_bytes_with_options",
        NATIVE_ONLY,
    ),
    runtime("std.http.body_bytes", "avocet_http_body_bytes", NATIVE_ONLY),
    runtime("std.http.headers", "avocet_http_headers", NATIVE_ONLY),
    runtime(
        "std.http.respond_bytes",
        "avocet_http_respond_bytes",
        NATIVE_ONLY,
    ),
    intrinsic("std.io.print", WASI),
    intrinsic("std.io.println", WASI),
    runtime("std.io.eprint", "avocet_io_eprint", NATIVE_ONLY),
    runtime("std.io.eprintln", "avocet_io_eprintln", NATIVE_ONLY),
    runtime("std.io.read_line", "avocet_io_read_line", WASI),
    intrinsic("std.json.encode", NATIVE_ONLY),
    intrinsic("std.json.decode", NATIVE_ONLY),
    intrinsic("std.math.sqrt", WASI),
    runtime(
        "std.mime.from_extension",
        "avocet_mime_from_extension",
        WASI,
    ),
    runtime("std.net.connect", "avocet_net_connect", NATIVE_ONLY),
    runtime("std.net.connect_tls", "avocet_net_connect_tls", NATIVE_ONLY),
    runtime("std.net.listen", "avocet_net_listen", NATIVE_ONLY),
    runtime("std.net.listen_tls", "avocet_net_listen_tls", NATIVE_ONLY),
    runtime("std.net.accept", "avocet_net_accept", NATIVE_ONLY),
    runtime("std.net.address", "avocet_net_address", NATIVE_ONLY),
    runtime("std.net.read", "avocet_net_read", NATIVE_ONLY),
    runtime("std.net.write", "avocet_net_write", NATIVE_ONLY),
    intrinsic("std.par.map", NATIVE_ONLY),
    intrinsic("std.par.zip_map", NATIVE_ONLY),
    intrinsic("std.par.reduce", NATIVE_ONLY),
    runtime("std.path.join", "avocet_path_join", WASI),
    runtime("std.path.parent", "avocet_path_parent", WASI),
    runtime("std.path.file_name", "avocet_path_file_name", WASI),
    runtime("std.path.stem", "avocet_path_stem", WASI),
    runtime("std.path.extension", "avocet_path_extension", WASI),
    runtime(
        "std.path.with_extension",
        "avocet_path_with_extension",
        WASI,
    ),
    runtime("std.path.is_absolute", "avocet_path_is_absolute", WASI),
    runtime("std.path.normalize", "avocet_path_normalize", WASI),
    runtime("std.path.components", "avocet_path_components", WASI),
    runtime("std.path.to_native", "avocet_path_to_native", WASI),
    runtime("std.path.separator", "avocet_path_separator", WASI),
    runtime("std.process.exit", "avocet_process_exit", NATIVE_ONLY),
    runtime("std.process.run", "avocet_process_run", NATIVE_ONLY),
    tensor_constructor("std.tensor.from_list", "avocet_tensor_from_list"),
    tensor_constructor("std.tensor.from_dlpack", "avocet_tensor_from_dlpack"),
    runtime("std.time.now", "avocet_time_now_ns", WASI),
    runtime("std.time.unix_ms", "avocet_time_unix_ms", WASI),
    runtime("std.time.sleep", "avocet_time_sleep_ns", WASI),
    intrinsic("std.time.sec", WASI),
    intrinsic("std.time.ms", WASI),
    intrinsic("std.time.us", WASI),
    intrinsic("std.time.ns", WASI),
    intrinsic("std.time.secs_f64", WASI),
    runtime("std.url.parse", "avocet_url_parse", WASI),
    method(
        "std.db.acquire",
        "std.db.Pool",
        "acquire",
        "avocet_db_acquire",
    ),
    method(
        "std.db.release",
        "std.db.Connection",
        "release",
        "avocet_db_release",
    ),
    method(
        "std.db.begin",
        "std.db.Connection",
        "begin",
        "avocet_db_begin",
    ),
    method(
        "std.db.conn_query",
        "std.db.Connection",
        "query",
        "avocet_db_conn_query",
    ),
    method(
        "std.db.tx_query",
        "std.db.Transaction",
        "query",
        "avocet_db_tx_query",
    ),
    method(
        "std.db.insert",
        "std.db.Transaction",
        "insert",
        "avocet_db_insert",
    ),
    method(
        "std.db.commit",
        "std.db.Transaction",
        "commit",
        "avocet_db_commit",
    ),
    method(
        "std.db.rollback",
        "std.db.Transaction",
        "rollback",
        "avocet_db_rollback",
    ),
    method(
        "std.tensor.shape",
        "std.tensor.Tensor",
        "shape",
        "avocet_tensor_shape",
    ),
    method(
        "std.tensor.device_type",
        "std.tensor.Tensor",
        "device_type",
        "avocet_tensor_device_type",
    ),
    method(
        "std.tensor.device_id",
        "std.tensor.Tensor",
        "device_id",
        "avocet_tensor_device_id",
    ),
    method(
        "std.tensor.to_list",
        "std.tensor.Tensor",
        "to_list",
        "avocet_tensor_to_list",
    ),
    method(
        "std.tensor.to_cpu",
        "std.tensor.Tensor",
        "to_cpu",
        "avocet_tensor_to_cpu",
    ),
    method(
        "std.tensor.to_cuda",
        "std.tensor.Tensor",
        "to_cuda",
        "avocet_tensor_to_cuda",
    ),
    method(
        "std.tensor.to_dlpack",
        "std.tensor.Tensor",
        "to_dlpack",
        "avocet_tensor_to_dlpack",
    ),
    method(
        "std.tensor.add",
        "std.tensor.Tensor",
        "add",
        "avocet_tensor_add",
    ),
    method(
        "std.tensor.matmul",
        "std.tensor.Tensor",
        "matmul",
        "avocet_tensor_matmul",
    ),
];

/// How values of a built-in type are stored, copied and released.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinKind {
    /// A 64-bit number. Copying it copies the word and nothing is released.
    Word,
    /// `std.arena.Id<T>`: two words without a heap object.
    PoolId,
    /// `std.arena.Pool<T>`: a reference-counted value with copy-on-write.
    Pool,
    /// A reference-counted socket or HTTP handle with its own release function.
    Network,
    /// A reference-counted database handle with its own release function.
    Database,
    /// A reference-counted tensor buffer.
    Tensor,
}

/// A readable property of a built-in type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Property {
    /// Part of the value itself, which each backend extracts.
    Inline,
    /// The result of the built-in method of the same name.
    Method,
}

#[derive(Clone, Copy, Debug)]
pub struct TypeBinding {
    /// The qualified name of an `extern struct`.
    pub name: &'static str,
    pub kind: BuiltinKind,
    pub fields: &'static [(&'static str, Property)],
}

const fn builtin_type(name: &'static str, kind: BuiltinKind) -> TypeBinding {
    TypeBinding {
        name,
        kind,
        fields: &[],
    }
}

pub const TYPE_BINDINGS: &[TypeBinding] = &[
    TypeBinding {
        name: "std.arena.Id",
        kind: BuiltinKind::PoolId,
        fields: &[
            ("index", Property::Inline),
            ("generation", Property::Inline),
        ],
    },
    TypeBinding {
        name: "std.arena.Pool",
        kind: BuiltinKind::Pool,
        fields: &[("len", Property::Method)],
    },
    builtin_type("std.db.Connection", BuiltinKind::Database),
    builtin_type("std.db.Pool", BuiltinKind::Database),
    builtin_type("std.db.Transaction", BuiltinKind::Database),
    builtin_type("std.http.Request", BuiltinKind::Network),
    builtin_type("std.http.Server", BuiltinKind::Network),
    builtin_type("std.net.Listener", BuiltinKind::Network),
    builtin_type("std.net.Stream", BuiltinKind::Network),
    builtin_type("std.tensor.Tensor", BuiltinKind::Tensor),
    builtin_type("std.time.Duration", BuiltinKind::Word),
    builtin_type("std.time.Instant", BuiltinKind::Word),
];

/// Marker traits that the compiler implements by the structure of a type.
pub const TRAIT_BINDINGS: &[&str] = &["std.json.Serialize", "std.json.Deserialize"];

/// Structs that the runtime builds field by field. Their layout is part of the runtime ABI.
pub const RUNTIME_RECORDS: &[&str] = &[
    "std.io.IoError",
    "std.json.JsonError",
    "std.process.ProcessOutput",
    "std.url.Url",
];

/// Contract clauses that the code of an intrinsic checks itself, with the text that
/// `stdlib/std` declares. A call of any other function with contracts goes through a generated
/// function that checks them.
pub const INTRINSIC_CONTRACTS: &[(&str, &[&str])] = &[
    ("std.par.map", &["ensures result.len == items.len"]),
    (
        "std.par.zip_map",
        &["requires a.len == b.len", "ensures result.len == a.len"],
    ),
];

static BY_NAME: LazyLock<HashMap<&'static str, &'static Binding>> =
    LazyLock::new(|| BINDINGS.iter().map(|b| (b.name, b)).collect());

/// The binding of a call of `callee`, such as `std.fs.read_text`.
pub fn binding(callee: &str) -> Option<&'static Binding> {
    if !callee.starts_with("std.") {
        return None;
    }
    BY_NAME.get(callee).copied()
}

/// The binding of the built-in `method` of `receiver`, if it runs a runtime function with the
/// receiver as the first argument.
pub fn method_binding(receiver: &str, method: &str) -> Option<&'static Binding> {
    BINDINGS.iter().find(
        |b| matches!(b.api, Api::Method { receiver: r, method: m } if r == receiver && m == method),
    )
}

/// The runtime function that a native call of `callee` runs.
pub fn runtime_symbol(callee: &str) -> Option<&'static str> {
    match binding(callee)?.native {
        Implementation::Runtime(symbol) => Some(symbol),
        Implementation::Intrinsic => None,
    }
}

pub fn type_binding(name: &str) -> Option<&'static TypeBinding> {
    if !name.starts_with("std.") {
        return None;
    }
    TYPE_BINDINGS.iter().find(|b| b.name == name)
}

pub fn builtin_kind(name: &str) -> Option<BuiltinKind> {
    type_binding(name).map(|b| b.kind)
}

/// What `catalog` declares without a binding, and each binding that it does not declare. The
/// runtime ABI, the layout of records and the code generators have their own checks in
/// `cargo xtask std verify-bindings`.
pub fn mismatches(catalog: &super::Catalog) -> Vec<String> {
    let mut found = Vec::new();
    let functions = || catalog.modules().iter().flat_map(|m| &m.functions);
    let types = || catalog.modules().iter().flat_map(|m| &m.types);
    for f in functions() {
        let name = f.qualified_name();
        if !f.is_extern {
            if binding(&name).is_some() {
                found.push(format!(
                    "'{name}' has an Avocet body and cannot also have a built-in binding"
                ));
            }
            continue;
        }
        if !matches!(binding(&name), Some(b) if b.api == Api::Function) {
            found.push(format!("'{name}' is declared but has no implementation"));
        }
        let declared: Vec<&str> = f.contracts.iter().map(|c| c.raw_text.trim()).collect();
        let checked = INTRINSIC_CONTRACTS.iter().find(|(n, _)| *n == name);
        // A generated function checks the clauses of a runtime function (`std_contracts`).
        let wraps = f.generic_params.is_empty()
            && matches!(binding(&name), Some(b) if b.native != Implementation::Intrinsic);
        if !(wraps && checked.is_none())
            && declared != checked.map_or(&[][..], |(_, clauses)| *clauses)
        {
            found.push(format!(
                "the code generated for '{name}' does not check the contracts {declared:?}"
            ));
        }
    }
    for b in BINDINGS {
        match b.api {
            Api::Function => {
                if !functions().any(|f| f.is_extern && f.qualified_name() == b.name) {
                    found.push(format!(
                        "'{}' has an implementation but no declaration",
                        b.name
                    ));
                }
            }
            Api::Method { receiver, method } => {
                let owner = catalog.receivers().iter().find(|r| r.name == receiver);
                if !owner.is_some_and(|r| r.methods.iter().any(|m| m.name == method)) {
                    found.push(format!(
                        "'{}' implements '{receiver}.{method}', which is not declared",
                        b.name
                    ));
                }
            }
        }
    }
    for ty in types() {
        let name = &ty.def.name;
        match (ty.is_extern, type_binding(name)) {
            (true, None) => found.push(format!("built-in type '{name}' has no implementation")),
            (false, Some(_)) => {
                found.push(format!(
                    "'{name}' is a built-in type but is declared 'struct'"
                ));
            }
            (true, Some(bound)) => {
                let declared: Vec<&str> = ty.def.fields.iter().map(|f| f.name.as_str()).collect();
                let bound: Vec<&str> = bound.fields.iter().map(|(name, _)| *name).collect();
                if declared != bound {
                    found.push(format!(
                        "'{name}' declares the fields {declared:?}, but its implementation has {bound:?}"
                    ));
                }
            }
            (false, None) => {}
        }
        if ty.is_extern == RUNTIME_RECORDS.contains(&name.as_str()) {
            found.push(format!(
                "'{name}' is {} the structs that the runtime builds",
                if ty.is_extern {
                    "a built-in type among"
                } else {
                    "missing from"
                }
            ));
        }
    }
    for name in TYPE_BINDINGS
        .iter()
        .map(|b| b.name)
        .chain(RUNTIME_RECORDS.iter().copied())
    {
        if catalog.std_type(name).is_none() {
            found.push(format!("'{name}' has an implementation but no declaration"));
        }
    }
    let traits: Vec<&str> = catalog
        .modules()
        .iter()
        .flat_map(|m| m.traits.iter().map(String::as_str))
        .collect();
    if traits != TRAIT_BINDINGS {
        found.push(format!(
            "the declared marker traits are {traits:?}, but the compiler knows {TRAIT_BINDINGS:?}"
        ));
    }
    found
}
