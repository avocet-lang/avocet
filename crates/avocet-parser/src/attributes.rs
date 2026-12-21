//! Built-in declaration attribute registry (RFC-0020).
//!
//! The set is closed: only the attributes listed in [`BUILTIN_ATTRIBUTES`] exist. HIR validates
//! names, targets, and arguments against this table, and `avocet fmt` uses it for the canonical
//! argument order. Adding an attribute requires its own RFC.

/// Semantic class of an attribute. Only the classes used by RFC-0020 exist.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum AttrKind {
    /// May be ignored by the compiler; never changes program results.
    OptimizationHint,
    /// API status reported at use sites.
    ApiMetadata,
}

/// Declaration kinds an attribute can be written on.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum AttrTarget {
    /// Top-level `fn` with a body (including `async fn`).
    Function,
    /// Method in an inherent `impl T { ... }` block.
    InherentMethod,
    /// Method signature inside `trait T { ... }`.
    TraitMethod,
    /// Method in `impl Trait for T { ... }`.
    TraitImplMethod,
    /// Top-level `extern fn` documentation signature.
    ExternFn,
    Struct,
    Enum,
    Trait,
    /// Module-level `const`.
    Const,
    StructField,
    EnumVariant,
    Use,
    Impl,
    Test,
}

impl AttrTarget {
    /// Human-readable target name used in diagnostics.
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Function => "a function",
            Self::InherentMethod => "a method",
            Self::TraitMethod => "a trait method declaration",
            Self::TraitImplMethod => "a trait implementation method",
            Self::ExternFn => "an 'extern fn' declaration",
            Self::Struct => "a struct",
            Self::Enum => "an enum",
            Self::Trait => "a trait",
            Self::Const => "a constant",
            Self::StructField => "a field",
            Self::EnumVariant => "an enum variant",
            Self::Use => "a 'use' declaration",
            Self::Impl => "an 'impl' block",
            Self::Test => "a 'test' block",
        }
    }
}

/// Value kind accepted by an attribute argument.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum AttrArgValue {
    /// Any plain string literal.
    String,
    /// Non-empty plain string literal.
    NonEmptyString,
    /// Plain string literal in package version format.
    PackageVersion,
}

/// One accepted named argument. The slice order is the canonical formatter order.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AttrArgSpec {
    pub key: &'static str,
    pub value: AttrArgValue,
}

/// Registry entry for one built-in attribute.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct AttrSpec {
    pub name: &'static str,
    pub kind: AttrKind,
    pub targets: &'static [AttrTarget],
    /// Accepted arguments in canonical order. All arguments are optional.
    pub args: &'static [AttrArgSpec],
}

const API_STATUS_TARGETS: &[AttrTarget] = &[
    AttrTarget::Function,
    AttrTarget::InherentMethod,
    AttrTarget::TraitMethod,
    AttrTarget::ExternFn,
    AttrTarget::Struct,
    AttrTarget::Enum,
    AttrTarget::Trait,
    AttrTarget::Const,
];

/// Every built-in attribute, sorted by name (the canonical formatter order).
pub const BUILTIN_ATTRIBUTES: &[AttrSpec] = &[
    AttrSpec {
        name: "deprecated",
        kind: AttrKind::ApiMetadata,
        targets: API_STATUS_TARGETS,
        args: &[
            AttrArgSpec {
                key: "since",
                value: AttrArgValue::PackageVersion,
            },
            AttrArgSpec {
                key: "replacement",
                value: AttrArgValue::NonEmptyString,
            },
            AttrArgSpec {
                key: "note",
                value: AttrArgValue::String,
            },
        ],
    },
    AttrSpec {
        name: "experimental",
        kind: AttrKind::ApiMetadata,
        targets: API_STATUS_TARGETS,
        args: &[
            AttrArgSpec {
                key: "since",
                value: AttrArgValue::PackageVersion,
            },
            AttrArgSpec {
                key: "note",
                value: AttrArgValue::String,
            },
        ],
    },
    AttrSpec {
        name: "inline",
        kind: AttrKind::OptimizationHint,
        targets: &[
            AttrTarget::Function,
            AttrTarget::InherentMethod,
            AttrTarget::TraitImplMethod,
        ],
        args: &[],
    },
];

/// Looks up a built-in attribute by its exact (case-sensitive) name.
pub fn builtin_attribute(name: &str) -> Option<&'static AttrSpec> {
    BUILTIN_ATTRIBUTES.iter().find(|spec| spec.name == name)
}

/// Canonical formatter rank of argument `key` within attribute `name`. Unknown attributes and
/// keys sort after the known keys, keeping their source order.
pub fn argument_rank(name: &str, key: &str) -> usize {
    builtin_attribute(name)
        .and_then(|spec| spec.args.iter().position(|arg| arg.key == key))
        .unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_is_sorted_by_name_and_lookup_is_case_sensitive() {
        let names: Vec<_> = BUILTIN_ATTRIBUTES.iter().map(|spec| spec.name).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
        assert!(builtin_attribute("inline").is_some());
        assert!(builtin_attribute("Inline").is_none());
        assert!(builtin_attribute("cfg").is_none());
    }

    #[test]
    fn argument_rank_follows_canonical_order() {
        assert!(argument_rank("deprecated", "since") < argument_rank("deprecated", "replacement"));
        assert!(argument_rank("deprecated", "replacement") < argument_rank("deprecated", "note"));
        assert_eq!(argument_rank("deprecated", "unknown"), usize::MAX);
        assert_eq!(argument_rank("unknown", "since"), usize::MAX);
    }
}
