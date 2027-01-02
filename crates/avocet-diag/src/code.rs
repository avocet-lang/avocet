use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ai_json::Severity;

/// Canonical Avocet diagnostic code registry.
///
/// - `E1xxx`: Lexical & syntax errors (including forbidden patterns)
/// - `E2xxx`: Memory / MVS aliasing (`E2041`) & mutability (`E2042`)
/// - `E3xxx`: Contract and runtime-check violations (`E3012`, `E3013`, `E3014`, `E3020`–`E3026`,
///   `E3099`)
/// - `E4xxx` / `W4xxx`: Type system, name resolution, and declaration attribute (RFC-0020)
///   diagnostics
/// - `E5xxx`: GPU / parallel kernel safety (`E5010`)
/// - `E6xxx` / `W6xxx`: FFI safety rules
/// - `W9xxx`: MCP guardrails (`W9001`)
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ErrorCode {
    // E1xxx: Lexical & Syntax
    E1001,
    E1002,
    E1003,
    E1004,
    E1005,
    E1010,
    E1011,
    E1012,
    E1013,
    E1014,
    E1015,
    E1016,
    E1020,
    E1021,
    E1022,
    E1023,
    E1024,
    E1025,
    E1026,
    E1027,
    E1028,
    E1029,
    E1030,
    /// Code nested deeper than the compiler processes.
    E1031,

    // E2xxx: Memory & Mutability
    E2041,
    E2042,
    E2043,
    E2044,

    // E3xxx: Contracts & Assertions
    E3012,
    E3013,
    E3014,
    E3020,
    E3021,
    E3022,
    E3023,
    E3024,
    E3025,
    /// Pool identity or reusable slot identity space is exhausted (RFC-0023).
    E3026,
    E3099,

    // E4xxx: Type Checker & Name Resolution
    E4001,
    E4002,
    E4003,
    E4004,
    E4005,
    E4006,
    E4007,
    E4008,
    E4009,
    E4010,
    E4011,
    E4012,
    W4013,
    E4014,
    /// `return` or `?` inside a closure passed to a built-in collection method.
    E4015,
    /// Malformed interpolation format spec, or one that does not fit the value's type.
    E4016,
    E4017,
    E4018,
    /// Unknown declaration attribute (RFC-0020).
    E4020,
    /// Invalid attribute argument: unknown key, non-string or interpolated value, malformed
    /// version, or parentheses on an attribute without arguments.
    E4021,
    /// Attribute on a declaration kind it does not support.
    E4022,
    /// The same attribute repeated on one declaration.
    E4023,
    /// The same argument repeated in one attribute.
    E4024,
    /// Use of a `@deprecated` declaration.
    W4025,
    /// Use of an `@experimental` declaration.
    W4026,

    /// Conflicting names in a WebAssembly component interface.
    E4027,
    /// A public function signature names a private type.
    E4028,
    /// An async function called without `await`, or used as a value.
    E4029,
    /// A call or operation that a contract clause may not contain.
    E4030,
    /// A generic function that needs instances for ever larger types.
    E4031,
    E4032,
    E4033,
    E4034,
    E4035,
    /// A built-in declaration outside the standard library, or an invalid one in it (RFC-0026).
    E4036,
    /// A value of a built-in type that a program builds, changes or takes apart (RFC-0026).
    E4037,

    // E5xxx: GPU / Parallel
    E5010,
    /// Repeated GPU readback and upload of the same buffer.
    W5011,

    // E6xxx / W6xxx: FFI
    E6010,
    E6022,
    W6030,

    // W7xxx: Compile-time cost
    /// A function so large that `--release` compiles it slowly.
    W7001,

    // W9xxx: MCP Guardrails
    W9001,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::E1001 => "E1001",
            Self::E1002 => "E1002",
            Self::E1003 => "E1003",
            Self::E1004 => "E1004",
            Self::E1005 => "E1005",
            Self::E1010 => "E1010",
            Self::E1011 => "E1011",
            Self::E1012 => "E1012",
            Self::E1013 => "E1013",
            Self::E1014 => "E1014",
            Self::E1015 => "E1015",
            Self::E1016 => "E1016",
            Self::E1020 => "E1020",
            Self::E1021 => "E1021",
            Self::E1022 => "E1022",
            Self::E1023 => "E1023",
            Self::E1024 => "E1024",
            Self::E1025 => "E1025",
            Self::E1026 => "E1026",
            Self::E1027 => "E1027",
            Self::E1028 => "E1028",
            Self::E1029 => "E1029",
            Self::E1030 => "E1030",
            Self::E1031 => "E1031",
            Self::E2041 => "E2041",
            Self::E2042 => "E2042",
            Self::E2043 => "E2043",
            Self::E2044 => "E2044",
            Self::E3012 => "E3012",
            Self::E3013 => "E3013",
            Self::E3014 => "E3014",
            Self::E3020 => "E3020",
            Self::E3021 => "E3021",
            Self::E3022 => "E3022",
            Self::E3023 => "E3023",
            Self::E3024 => "E3024",
            Self::E3025 => "E3025",
            Self::E3026 => "E3026",
            Self::E3099 => "E3099",
            Self::E4001 => "E4001",
            Self::E4002 => "E4002",
            Self::E4003 => "E4003",
            Self::E4004 => "E4004",
            Self::E4005 => "E4005",
            Self::E4006 => "E4006",
            Self::E4007 => "E4007",
            Self::E4008 => "E4008",
            Self::E4009 => "E4009",
            Self::E4010 => "E4010",
            Self::E4011 => "E4011",
            Self::E4012 => "E4012",
            Self::W4013 => "W4013",
            Self::E4014 => "E4014",
            Self::E4015 => "E4015",
            Self::E4016 => "E4016",
            Self::E4017 => "E4017",
            Self::E4018 => "E4018",
            Self::E4020 => "E4020",
            Self::E4021 => "E4021",
            Self::E4022 => "E4022",
            Self::E4023 => "E4023",
            Self::E4024 => "E4024",
            Self::E4027 => "E4027",
            Self::E4028 => "E4028",
            Self::E4029 => "E4029",
            Self::E4030 => "E4030",
            Self::E4031 => "E4031",
            Self::E4032 => "E4032",
            Self::E4033 => "E4033",
            Self::E4034 => "E4034",
            Self::E4035 => "E4035",
            Self::E4036 => "E4036",
            Self::E4037 => "E4037",
            Self::W4025 => "W4025",
            Self::W4026 => "W4026",
            Self::E5010 => "E5010",
            Self::E6010 => "E6010",
            Self::E6022 => "E6022",
            Self::W6030 => "W6030",
            Self::W5011 => "W5011",
            Self::W7001 => "W7001",
            Self::W9001 => "W9001",
        }
    }

    pub const fn severity(self) -> Severity {
        match self {
            Self::W4013
            | Self::W4025
            | Self::W4026
            | Self::W5011
            | Self::W6030
            | Self::W7001
            | Self::W9001 => Severity::Warning,
            _ => Severity::Error,
        }
    }

    pub const fn category(self) -> &'static str {
        match self {
            Self::E1001 | Self::E1002 | Self::E1003 | Self::E1004 | Self::E1005 => "lexical_error",
            Self::E1010
            | Self::E1011
            | Self::E1012
            | Self::E1013
            | Self::E1014
            | Self::E1015
            | Self::E1016 => "forbidden_syntax",
            Self::E1020
            | Self::E1021
            | Self::E1022
            | Self::E1023
            | Self::E1024
            | Self::E1025
            | Self::E1026
            | Self::E1027
            | Self::E1028
            | Self::E1029
            | Self::E1030 => "syntax_error",
            Self::E1031 => "nesting_too_deep",
            Self::E2041 => "aliasing_violation",
            Self::E2042 => "immutability_violation",
            Self::E2043 => "second_class_reference_escape",
            Self::E2044 => "orphan_task_escape",
            Self::E3012 => "contract_unmet",
            Self::E3013 => "postcondition_failed",
            Self::E3014 => "invariant_violated",
            Self::E3020 => "division_by_zero",
            Self::E3021 => "integer_overflow",
            Self::E3022 => "callback_released",
            Self::E3023 => "index_out_of_bounds",
            Self::E3024 => "invalid_shift_count",
            Self::E3025 => "invalid_clamp_bounds",
            Self::E3026 => "pool_identity_exhausted",
            Self::E3099 => "assertion_failed",
            Self::E4001 => "type_mismatch",
            Self::E4002 => "undefined_symbol",
            Self::E4003 => "arity_mismatch",
            Self::E4004 => "duplicate_definition",
            Self::E4005 => "not_callable",
            Self::E4006 => "missing_return",
            Self::E4007 => "non_const_expression",
            Self::E4008 => "unknown_member",
            Self::E4009 => "missing_field",
            Self::E4010 => "missing_trait_method",
            Self::E4011 => "private_symbol",
            Self::E4012 => "non_exhaustive_match",
            Self::W4013 => "unreachable_match_arm",
            Self::E4014 => "trait_bound_unsatisfied",
            Self::E4015 => "closure_control_flow",
            Self::E4016 => "invalid_format_spec",
            Self::E4017 => "not_yet_compiled",
            Self::E4018 => "await_outside_async",
            Self::E4020 => "unknown_attribute",
            Self::E4021 => "invalid_attribute_argument",
            Self::E4022 => "unsupported_attribute_target",
            Self::E4023 => "duplicate_attribute",
            Self::E4024 => "duplicate_attribute_argument",
            Self::E4027 => "wit_name_collision",
            Self::E4028 => "private_type_in_public_signature",
            Self::E4029 => "missing_await",
            Self::E4030 => "invalid_contract_call",
            Self::E4031 => "endless_generic_instances",
            Self::E4032 => "trait_implementation_precondition",
            Self::E4033 => "dependency_lock_missing",
            Self::E4034 => "dependency_lock_stale",
            Self::E4035 => "dependency_snapshot_missing",
            Self::E4036 => "invalid_builtin_declaration",
            Self::E4037 => "builtin_value_is_opaque",
            Self::W4025 => "deprecated_use",
            Self::W4026 => "experimental_use",
            Self::E5010 => "dynamic_rc_in_kernel",
            Self::E6010 => "ffi_view_escape",
            Self::E6022 => "ffi_unchecked_null",
            Self::W6030 => "ffi_missing_defer",
            Self::W5011 => "hal_transfer_ping_pong",
            Self::W7001 => "large_function",
            Self::W9001 => "contract_weakened",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
