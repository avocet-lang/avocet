//! The value of each parameter and result of the runtime functions behind `stdlib/std`, and the
//! layout of the structs that they build (RFC-0026).
//!
//! [`crate::core::CORE_FNS`] gives the machine class of a value: a word can be an integer, a
//! string or a handle. This table states which one a function reads and returns.
//! `cargo xtask std verify-bindings` compares it with the declarations of `stdlib/std`, so change
//! an entry only together with its function.
//!
//! Ownership is the same for every function: it borrows its arguments and returns an owned value.

use StdValue::{
    Bool, Element, Handle, I64, List, Nanos, Optional, Record, Result, Str, Tuple, U8, Unit,
};

/// A value as a runtime function reads or returns it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StdValue {
    /// No value, or a word that the caller ignores.
    Unit,
    Bool,
    U8,
    I64,
    F64,
    Str,
    /// The element type of a tensor, which the hidden argument of a constructor names.
    Element,
    List(&'static Self),
    Optional(&'static Self),
    /// The value of `Ok` and of `Err`.
    Result(&'static Self, &'static Self),
    Tuple(&'static [Self]),
    /// An allocation with the fields of a declared struct.
    Record(&'static RecordLayout),
    /// A value with its own allocator, and the function that releases it.
    Handle(&'static str, &'static str),
    /// A count of nanoseconds with its own type.
    Nanos(&'static str),
}

#[derive(Debug, PartialEq, Eq)]
pub struct RecordLayout {
    pub name: &'static str,
    pub size: usize,
    pub align: usize,
    /// Name, value and byte offset, in memory order.
    pub fields: &'static [(&'static str, StdValue, usize)],
}

#[derive(Debug)]
pub struct StdFn {
    /// A name in [`crate::core::CORE_FNS`].
    pub symbol: &'static str,
    pub params: &'static [StdValue],
    /// Words after `params` that the compiler adds.
    pub hidden: usize,
    pub ret: StdValue,
}

/// Declares the struct that the runtime writes and the layout that the verification reads, so
/// that the two cannot differ.
macro_rules! records {
    ($($(#[$doc:meta])* $layout:ident = $record:ident($name:literal) {
        $($field:ident: $value:expr),+ $(,)?
    })+) => {$(
        $(#[$doc])*
        #[repr(C)]
        // The WASM runtime has no subprocesses.
        #[cfg_attr(target_family = "wasm", allow(dead_code))]
        pub(crate) struct $record {
            $(pub $field: i64),+
        }

        impl $record {
            /// Moves the fields into a new Avocet value.
            pub(crate) fn into_value(self) -> i64 {
                let value = crate::alloc::avocet_alloc(size_of::<Self>(), align_of::<Self>())
                    .cast::<Self>();
                // SAFETY: the allocation has the size and alignment of the struct.
                unsafe { value.write(self) };
                value as i64
            }
        }

        static $layout: RecordLayout = RecordLayout {
            name: $name,
            size: size_of::<$record>(),
            align: align_of::<$record>(),
            fields: &[
                $((stringify!($field), $value, std::mem::offset_of!($record, $field))),+
            ],
        };
    )+

    /// Every struct that the runtime builds.
    pub static STD_RECORDS: &[&RecordLayout] = &[$(&$layout),+];
    };
}

records! {
    IO_ERROR = IoErrorRecord("std.io.IoError") {
        message: Str,
    }
    JSON_ERROR = JsonErrorRecord("std.json.JsonError") {
        msg: Str,
        line: I64,
        column: I64,
    }
    PROCESS_OUTPUT = ProcessOutputRecord("std.process.ProcessOutput") {
        exit_code: I64,
        signal: I64,
        stdout: List(&U8),
        stderr: List(&U8),
    }
    URL = UrlRecord("std.url.Url") {
        scheme: Str,
        host: Optional(&Str),
        port: Optional(&I64),
        path: Str,
        query: Optional(&Str),
        fragment: Optional(&Str),
    }
}

const fn net(name: &'static str) -> StdValue {
    Handle(name, "avocet_net_drop")
}

const fn db(name: &'static str) -> StdValue {
    Handle(name, "avocet_db_drop")
}

/// A result whose error is a message.
const fn io(ok: &'static StdValue) -> StdValue {
    Result(ok, &Str)
}

const LISTENER: StdValue = net("std.net.Listener");
const STREAM: StdValue = net("std.net.Stream");
const SERVER: StdValue = net("std.http.Server");
const REQUEST: StdValue = net("std.http.Request");
const DB_POOL: StdValue = db("std.db.Pool");
const CONNECTION: StdValue = db("std.db.Connection");
const TRANSACTION: StdValue = db("std.db.Transaction");
const TENSOR: StdValue = Handle("std.tensor.Tensor", "avocet_tensor_drop");
const PY_OBJECT: StdValue = Handle("py.Object", "avocet_py_object_drop");
const PY_ERROR: StdValue = Handle("PyError", "avocet_py_error_drop");
const DURATION: StdValue = Nanos("std.time.Duration");
const INSTANT: StdValue = Nanos("std.time.Instant");
const STRS: StdValue = List(&Str);
const BYTES: StdValue = List(&U8);
const HEADERS: StdValue = List(&Tuple(&[Str, Str]));
/// `[str?]`: the values of a row or the parameters of a statement.
const NULLABLE: StdValue = List(&Optional(&Str));
const ROWS: StdValue = io(&List(&NULLABLE));
const TEXT_RESPONSE: StdValue = io(&Tuple(&[I64, Str]));
const BINARY_RESPONSE: StdValue = io(&Tuple(&[I64, HEADERS, BYTES]));

macro_rules! std_fns {
    ($($symbol:ident($($param:expr),* $(; $hidden:literal)?) -> $ret:expr;)*) => {
        /// Every runtime function that a declaration of `stdlib/std` or a built-in method binds.
        pub static STD_FNS: &[StdFn] = &[$(StdFn {
            symbol: stringify!($symbol),
            params: &[$($param),*],
            hidden: 0 $(+ $hidden)?,
            ret: $ret,
        }),*];
    };
}

std_fns! {
    avocet_db_sqlite(Str, I64) -> io(&DB_POOL);
    avocet_db_postgres(Str, I64) -> io(&DB_POOL);
    avocet_db_acquire(DB_POOL) -> io(&CONNECTION);
    avocet_db_release(CONNECTION) -> Unit;
    avocet_db_begin(CONNECTION) -> io(&TRANSACTION);
    avocet_db_conn_query(CONNECTION, Str, NULLABLE) -> ROWS;
    avocet_db_tx_query(TRANSACTION, Str, NULLABLE) -> ROWS;
    avocet_db_insert(TRANSACTION, Str, STRS, NULLABLE) -> io(&I64);
    avocet_db_commit(TRANSACTION) -> io(&Unit);
    avocet_db_rollback(TRANSACTION) -> io(&Unit);
    avocet_env_args() -> STRS;
    avocet_env_var(Str) -> Optional(&Str);
    avocet_fs_read_bytes(Str) -> io(&BYTES);
    avocet_fs_write_bytes(Str, BYTES) -> io(&Unit);
    avocet_fs_read_text(Str) -> io(&Str);
    avocet_fs_read_text_async(Str) -> io(&Str);
    avocet_fs_read_lines(Str) -> io(&STRS);
    avocet_fs_write_text(Str, Str) -> io(&Unit);
    avocet_fs_write_text_async(Str, Str) -> io(&Unit);
    avocet_fs_write_new(Str, Str) -> io(&Unit);
    avocet_fs_append_text(Str, Str) -> io(&Unit);
    avocet_fs_exists(Str) -> Bool;
    avocet_fs_is_file(Str) -> Bool;
    avocet_fs_is_dir(Str) -> Bool;
    avocet_fs_create_dir(Str) -> io(&Unit);
    avocet_fs_list_dir(Str) -> io(&STRS);
    avocet_fs_file_size(Str) -> io(&I64);
    avocet_fs_modified_ms(Str) -> io(&I64);
    avocet_fs_copy(Str, Str) -> io(&I64);
    avocet_fs_rename(Str, Str) -> io(&Unit);
    avocet_fs_rename_new(Str, Str) -> io(&Unit);
    avocet_fs_remove_file(Str) -> io(&Unit);
    avocet_fs_remove_dir(Str) -> io(&Unit);
    avocet_fs_remove_dir_all(Str) -> io(&Unit);
    avocet_fs_temp_dir() -> Str;
    avocet_fs_current_dir() -> io(&Str);
    avocet_http_get_text(Str) -> io(&Str);
    avocet_http_request(Str, Str, Str) -> TEXT_RESPONSE;
    avocet_http_request_with_options(Str, Str, Str, Str, Bool) -> TEXT_RESPONSE;
    avocet_http_listen(Str) -> io(&SERVER);
    avocet_http_listen_tls(Str, Str, Str) -> io(&SERVER);
    avocet_http_accept(SERVER) -> io(&REQUEST);
    avocet_http_address(SERVER) -> io(&Str);
    avocet_http_method(REQUEST) -> Str;
    avocet_http_target(REQUEST) -> Str;
    avocet_http_body(REQUEST) -> io(&Str);
    avocet_http_protocol(REQUEST) -> Str;
    avocet_http_respond(REQUEST, I64, Str) -> io(&Unit);
    avocet_http_respond_with_content_type(REQUEST, I64, Str, Str) -> io(&Unit);
    avocet_http_request_bytes(Str, Str, HEADERS, BYTES) -> BINARY_RESPONSE;
    avocet_http_request_bytes_with_options(Str, Str, HEADERS, BYTES, Str, Bool) -> BINARY_RESPONSE;
    avocet_http_body_bytes(REQUEST) -> BYTES;
    avocet_http_headers(REQUEST) -> io(&HEADERS);
    avocet_http_respond_bytes(REQUEST, I64, HEADERS, BYTES) -> io(&Unit);
    avocet_io_eprint(Str) -> Unit;
    avocet_io_eprintln(Str) -> Unit;
    avocet_io_read_line() -> Result(&Optional(&Str), &Record(&IO_ERROR));
    avocet_mime_from_extension(Str) -> Optional(&Str);
    avocet_net_connect(Str) -> io(&STREAM);
    avocet_net_connect_tls(Str, Str, Str) -> io(&STREAM);
    avocet_net_listen(Str) -> io(&LISTENER);
    avocet_net_listen_tls(Str, Str, Str) -> io(&LISTENER);
    avocet_net_accept(LISTENER) -> io(&STREAM);
    avocet_net_address(LISTENER) -> io(&Str);
    avocet_net_read(STREAM, I64) -> io(&List(&I64));
    avocet_net_write(STREAM, List(&I64)) -> io(&Unit);
    avocet_path_join(Str, Str) -> Str;
    avocet_path_parent(Str) -> Optional(&Str);
    avocet_path_file_name(Str) -> Optional(&Str);
    avocet_path_stem(Str) -> Optional(&Str);
    avocet_path_extension(Str) -> Optional(&Str);
    avocet_path_with_extension(Str, Str) -> Str;
    avocet_path_is_absolute(Str) -> Bool;
    avocet_path_normalize(Str) -> Str;
    avocet_path_components(Str) -> STRS;
    avocet_path_to_native(Str) -> Str;
    avocet_path_separator() -> Str;
    avocet_process_exit(I64) -> Unit;
    avocet_process_run(Str, STRS, Optional(&BYTES), I64, I64) -> io(&Record(&PROCESS_OUTPUT));
    avocet_tensor_from_list(List(&Element), List(&I64); 1) -> io(&TENSOR);
    avocet_tensor_from_dlpack(PY_OBJECT; 1) -> Result(&TENSOR, &PY_ERROR);
    avocet_tensor_to_dlpack(TENSOR) -> Result(&PY_OBJECT, &PY_ERROR);
    avocet_tensor_shape(TENSOR) -> List(&I64);
    avocet_tensor_device_type(TENSOR) -> I64;
    avocet_tensor_device_id(TENSOR) -> I64;
    avocet_tensor_to_list(TENSOR) -> io(&List(&Element));
    avocet_tensor_to_cpu(TENSOR) -> io(&TENSOR);
    avocet_tensor_to_cuda(TENSOR, I64) -> io(&TENSOR);
    avocet_tensor_add(TENSOR, TENSOR) -> io(&TENSOR);
    avocet_tensor_matmul(TENSOR, TENSOR) -> io(&TENSOR);
    avocet_time_now_ns() -> INSTANT;
    avocet_time_unix_ms() -> I64;
    avocet_time_sleep_ns(DURATION) -> Unit;
    avocet_url_parse(Str) -> io(&Record(&URL));
}
