//! Declaration attribute validation and API status diagnostics (RFC-0020).
//!
//! Validation turns the parser's raw [`ast::Attribute`]s into typed metadata once, against the
//! closed registry in [`avocet_parser::attributes`]. Only valid attributes reach the metadata:
//! `@inline` becomes [`FnSig::inline_hint`](crate::FnSig::inline_hint) and the state attributes
//! become an [`ApiStatus`] keyed by [`ApiKey`]. Use sites report `W4025`/`W4026` through
//! [`ApiUse`] records that [`api_use_diagnostics`] merges per use path.

use std::collections::BTreeMap;

use avocet_diag::{ByteSpan, Diagnostic, DiagnosticSpan, ErrorCode, Patch, SourceFile, SpanRole};
use avocet_parser::attributes::{AttrArgValue, AttrTarget, builtin_attribute};
use avocet_parser::{self as ast, AttrValue};
use serde::{Deserialize, Serialize};

/// API status of one declaration. Both states are independent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated: Option<ApiState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experimental: Option<ApiState>,
}

impl ApiStatus {
    pub const fn is_empty(&self) -> bool {
        self.deprecated.is_none() && self.experimental.is_none()
    }
}

/// Arguments of one `@deprecated` or `@experimental` attribute and where it was declared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// Advisory text only; it is not resolved as a symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Display name of the declaration (`parse`, `Parser.run`, `Shape.area`).
    pub name: String,
    /// Location of the declaration name with line and column already computed, so another
    /// module can report it without the declaring module's source.
    pub declaration: DiagnosticSpan,
}

impl ApiState {
    /// `since V. note. Use `R` instead.` for documentation and IDE hover; empty when the
    /// attribute has no arguments.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(since) = &self.since {
            parts.push(format!("since {since}."));
        }
        if let Some(note) = &self.note {
            parts.push(note.clone());
        }
        if let Some(replacement) = &self.replacement {
            parts.push(format!("Use `{replacement}` instead."));
        }
        parts.join(" ")
    }
}

/// The kind of declaration an [`ApiStatus`] belongs to, named as in its defining module.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ApiKey {
    Fn(String),
    ExternFn(String),
    /// Struct or enum.
    Type(String),
    Trait(String),
    Const(String),
    /// Method of an inherent `impl Type`.
    Method {
        ty: String,
        name: String,
    },
    /// Method declared in `trait Trait`.
    TraitMethod {
        tr: String,
        name: String,
    },
}

impl ApiKey {
    /// Stable string form used as the key of exported status tables.
    pub fn as_key(&self) -> String {
        match self {
            Self::Fn(n) => format!("fn:{n}"),
            Self::ExternFn(n) => format!("extern:{n}"),
            Self::Type(n) => format!("type:{n}"),
            Self::Trait(n) => format!("trait:{n}"),
            Self::Const(n) => format!("const:{n}"),
            Self::Method { ty, name } => format!("method:{ty}.{name}"),
            Self::TraitMethod { tr, name } => format!("trait_method:{tr}.{name}"),
        }
    }
}

/// Status tables keyed by [`ApiKey::as_key`]. Only declarations with a state appear.
pub type ApiStatusTable = BTreeMap<String, ApiStatus>;

/// Valid metadata of one declaration's attributes.
#[derive(Clone, Debug, Default)]
pub(crate) struct ValidatedAttrs {
    pub inline: bool,
    pub status: ApiStatus,
}

/// Which state a use site reports.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ApiUseKind {
    Deprecated,
    Experimental,
}

/// One reference to a declaration with a state, before use paths are merged.
#[derive(Clone, Debug)]
pub(crate) struct ApiUse {
    pub kind: ApiUseKind,
    pub span: ByteSpan,
    pub state: ApiState,
}

/// Validates `attrs` written on a declaration of kind `target` named `name` (whose name token is
/// `name_span`). Errors go to `diagnostics`; only attributes without errors become metadata.
pub(crate) fn validate_attributes(
    source: &SourceFile,
    attrs: &[ast::Attribute],
    target: AttrTarget,
    name: &str,
    name_span: ByteSpan,
    diagnostics: &mut Vec<Diagnostic>,
) -> ValidatedAttrs {
    let mut out = ValidatedAttrs::default();
    let mut seen: Vec<(&str, ByteSpan)> = Vec::new();
    for attr in attrs {
        let attr_name = attr.name.name.as_str();
        let Some(spec) = builtin_attribute(attr_name) else {
            diagnostics.push(unknown_attribute(source, attr));
            continue;
        };
        if !spec.targets.contains(&target) {
            diagnostics.push(unsupported_target(source, attr, target));
            continue;
        }
        if let Some(&(_, first)) = seen.iter().find(|(n, _)| *n == attr_name) {
            diagnostics.push(
                Diagnostic::builder(
                    ErrorCode::E4023,
                    format!("Attribute '@{attr_name}' is repeated on '{name}'."),
                )
                .with_span(source.diagnostic_span(
                    attr.span,
                    SpanRole::Primary,
                    Some("duplicate attribute".to_string()),
                    true,
                ))
                .with_span(source.diagnostic_span(
                    first,
                    SpanRole::Secondary,
                    Some("first written here".to_string()),
                    false,
                ))
                .build(),
            );
            continue;
        }
        seen.push((attr_name, attr.span));

        let mut valid = true;
        // Empty parentheses are a second spelling of the bare attribute (RFC-0020).
        if attr.has_parens && (spec.args.is_empty() || attr.args.is_empty()) {
            let message = if spec.args.is_empty() {
                format!("Attribute '@{attr_name}' takes no arguments; write '@{attr_name}'.")
            } else {
                format!("Write '@{attr_name}' without parentheses when it has no arguments.")
            };
            invalid_argument(
                source,
                diagnostics,
                message,
                attr.span,
                "remove the parentheses",
            );
            valid = false;
        }
        let mut values: BTreeMap<&str, String> = BTreeMap::new();
        let mut seen_keys: Vec<(&str, ByteSpan)> = Vec::new();
        for arg in &attr.args {
            let key = arg.key.name.as_str();
            if let Some(&(_, first)) = seen_keys.iter().find(|(k, _)| *k == key) {
                diagnostics.push(
                    Diagnostic::builder(
                        ErrorCode::E4024,
                        format!("Argument '{key}' is repeated in '@{attr_name}'."),
                    )
                    .with_span(source.diagnostic_span(
                        arg.span,
                        SpanRole::Primary,
                        Some("duplicate argument".to_string()),
                        true,
                    ))
                    .with_span(source.diagnostic_span(
                        first,
                        SpanRole::Secondary,
                        Some("first written here".to_string()),
                        false,
                    ))
                    .build(),
                );
                valid = false;
                continue;
            }
            seen_keys.push((key, arg.span));
            if spec.args.is_empty() {
                // Already reported as "takes no arguments".
                continue;
            }
            let Some(arg_spec) = spec.args.iter().find(|a| a.key == key) else {
                let expected: Vec<_> = spec.args.iter().map(|a| a.key).collect();
                invalid_argument(
                    source,
                    diagnostics,
                    format!(
                        "Unknown argument '{key}' for '@{attr_name}'; expected {}.",
                        expected.join(", ")
                    ),
                    arg.key.span,
                    "unknown argument",
                );
                valid = false;
                continue;
            };
            let text = match &arg.value {
                AttrValue::Str(text) => text,
                AttrValue::Interpolated => {
                    invalid_argument(
                        source,
                        diagnostics,
                        format!(
                            "Argument '{key}' of '@{attr_name}' must be a string literal without interpolation."
                        ),
                        arg.value_span,
                        "interpolation is not allowed here",
                    );
                    valid = false;
                    continue;
                }
                AttrValue::Invalid => {
                    invalid_argument(
                        source,
                        diagnostics,
                        format!(
                            "Argument '{key}' of '@{attr_name}' must be a string literal; expressions are not allowed."
                        ),
                        arg.value_span,
                        "expected a string literal",
                    );
                    valid = false;
                    continue;
                }
            };
            let problem = match arg_spec.value {
                AttrArgValue::String => None,
                AttrArgValue::NonEmptyString if text.trim().is_empty() => Some(format!(
                    "Argument '{key}' of '@{attr_name}' must not be empty."
                )),
                AttrArgValue::NonEmptyString => None,
                AttrArgValue::PackageVersion if !avocet_pkg::is_valid_package_version(text) => {
                    Some(format!(
                        "Argument '{key}' of '@{attr_name}' must be a package version such as \"1.2.0\"; found \"{text}\"."
                    ))
                }
                AttrArgValue::PackageVersion => None,
            };
            if let Some(message) = problem {
                invalid_argument(
                    source,
                    diagnostics,
                    message,
                    arg.value_span,
                    "invalid value",
                );
                valid = false;
                continue;
            }
            values.insert(arg_spec.key, text.clone());
        }
        if !valid {
            continue;
        }
        let state = || ApiState {
            since: values.get("since").cloned(),
            replacement: values.get("replacement").cloned(),
            note: values.get("note").cloned(),
            name: name.to_string(),
            declaration: source.diagnostic_span(
                name_span,
                SpanRole::Secondary,
                Some(format!("'{name}' is marked '@{attr_name}' here")),
                true,
            ),
        };
        match attr_name {
            "inline" => out.inline = true,
            "deprecated" => out.status.deprecated = Some(state()),
            "experimental" => out.status.experimental = Some(state()),
            _ => unreachable!("every registry entry is handled"),
        }
    }
    out
}

fn unknown_attribute(source: &SourceFile, attr: &ast::Attribute) -> Diagnostic {
    let name = &attr.name.name;
    let suggestion = avocet_parser::attributes::BUILTIN_ATTRIBUTES
        .iter()
        .find(|spec| spec.name.eq_ignore_ascii_case(name));
    let mut message = format!("Unknown attribute '@{name}'.");
    if let Some(spec) = suggestion {
        message.push_str(&format!(
            " Attribute names are case-sensitive; did you mean '@{}'?",
            spec.name
        ));
    } else if name == "cfg" {
        message.push_str(
            " Avocet has no conditional compilation; keep platform differences in the standard library, HAL, or packages.",
        );
    } else {
        message.push_str(
            " The built-in attributes are '@deprecated', '@experimental', and '@inline'.",
        );
    }
    let mut builder =
        Diagnostic::builder(ErrorCode::E4020, message).with_span(source.diagnostic_span(
            attr.name.span,
            SpanRole::Primary,
            Some("unknown attribute".to_string()),
            true,
        ));
    if let Some(spec) = suggestion {
        builder = builder.with_patch(Patch {
            patch_id: "p1".to_string(),
            title: format!("Rename to '@{}'", spec.name),
            strategy: "replace_token".to_string(),
            confidence: 0.9,
            safe_auto_apply: true,
            hint: None,
            edits: vec![source.text_edit(attr.name.span, spec.name)],
        });
    }
    builder.build()
}

fn unsupported_target(
    source: &SourceFile,
    attr: &ast::Attribute,
    target: AttrTarget,
) -> Diagnostic {
    let name = &attr.name.name;
    let mut message = format!(
        "Attribute '@{name}' cannot be applied to {}.",
        target.describe()
    );
    match (name.as_str(), target) {
        ("inline", AttrTarget::TraitMethod | AttrTarget::ExternFn) => {
            message.push_str(" '@inline' needs a function body.");
        }
        (_, AttrTarget::TraitImplMethod) => {
            message.push_str(" Put it on the method declaration in the trait instead.");
        }
        _ => {}
    }
    Diagnostic::builder(ErrorCode::E4022, message)
        .with_span(source.diagnostic_span(
            attr.span,
            SpanRole::Primary,
            Some(format!("not allowed on {}", target.describe())),
            true,
        ))
        .build()
}

fn invalid_argument(
    source: &SourceFile,
    diagnostics: &mut Vec<Diagnostic>,
    message: String,
    span: ByteSpan,
    label: &str,
) {
    diagnostics.push(
        Diagnostic::builder(ErrorCode::E4021, message)
            .with_span(source.diagnostic_span(
                span,
                SpanRole::Primary,
                Some(label.to_string()),
                true,
            ))
            .build(),
    );
}

/// Merges use-site records into one diagnostic per use path and kind: a record whose span lies
/// inside another record's span of the same kind joins it. Each declaration appears once.
pub(crate) fn api_use_diagnostics(source: &SourceFile, mut uses: Vec<ApiUse>) -> Vec<Diagnostic> {
    uses.sort_by(|a, b| {
        (a.kind, a.span.start, std::cmp::Reverse(a.span.end)).cmp(&(
            b.kind,
            b.span.start,
            std::cmp::Reverse(b.span.end),
        ))
    });
    let mut groups: Vec<(ApiUseKind, ByteSpan, Vec<ApiState>)> = Vec::new();
    for u in uses {
        if let Some((kind, outer, states)) = groups.last_mut()
            && *kind == u.kind
            && outer.start <= u.span.start
            && u.span.end <= outer.end
        {
            if !states.iter().any(|s| s.declaration == u.state.declaration) {
                states.push(u.state);
            }
            continue;
        }
        groups.push((u.kind, u.span, vec![u.state]));
    }
    groups
        .into_iter()
        .map(|(kind, span, states)| {
            let (code, word, label) = match kind {
                ApiUseKind::Deprecated => {
                    (ErrorCode::W4025, "deprecated", "deprecated API used here")
                }
                ApiUseKind::Experimental => (
                    ErrorCode::W4026,
                    "experimental",
                    "experimental API used here",
                ),
            };
            let message = states
                .iter()
                .map(|state| describe_state(state, word))
                .collect::<Vec<_>>()
                .join(" ");
            let mut builder = Diagnostic::builder(code, message).with_span(source.diagnostic_span(
                span,
                SpanRole::Primary,
                Some(label.to_string()),
                true,
            ));
            for state in states {
                builder = builder.with_span(state.declaration);
            }
            builder.build()
        })
        .collect()
}

fn describe_state(state: &ApiState, word: &str) -> String {
    let mut text = format!("'{}' is {word}", state.name);
    if let Some(since) = &state.since {
        text.push_str(&format!(" since {since}"));
    }
    text.push('.');
    if let Some(note) = &state.note {
        text.push(' ');
        text.push_str(note.trim_end_matches('.'));
        text.push('.');
    }
    if let Some(replacement) = &state.replacement {
        text.push_str(&format!(" Use '{replacement}' instead."));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use avocet_diag::SpanRole;

    /// RFC-0020 path merging. The grammar has no path through two declarations with a state
    /// yet (modules, variants and fields take none, `use ... as` names modules), so this
    /// drives the merge with the records such a path would produce: uses of one kind nested in
    /// one path become one diagnostic naming each declaration once; another kind and another
    /// path stay separate.
    #[test]
    fn nested_uses_merge_per_kind_and_keep_every_declaration() {
        let text = "fn f() {}\nfn g() {}\nx = lib.Old.make()\ny = lib.Old\n";
        let source = SourceFile::new("m.avo", text);
        let at = |needle: &str, nth: usize| {
            let start = text.match_indices(needle).nth(nth).unwrap().0;
            ByteSpan::new(start, start + needle.len())
        };
        let state = |name: &str, decl: ByteSpan| ApiState {
            since: Some("1.0.0".into()),
            replacement: None,
            note: None,
            name: name.into(),
            declaration: source.diagnostic_span(decl, SpanRole::Secondary, None, false),
        };
        let old = state("Old", at("f", 0));
        let make = state("Old.make", at("g", 0));
        let used = |kind, span, state: &ApiState| ApiUse {
            kind,
            span,
            state: state.clone(),
        };
        let deprecated = ApiUseKind::Deprecated;
        let diags = api_use_diagnostics(
            &source,
            vec![
                used(deprecated, at("lib.Old.make", 0), &make),
                used(deprecated, at("lib.Old", 0), &old),
                // The same declaration again inside the path is named once.
                used(deprecated, at("Old", 0), &old),
                used(ApiUseKind::Experimental, at("lib.Old", 0), &old),
                used(deprecated, at("lib.Old", 1), &old),
            ],
        );
        let rows: Vec<_> = diags
            .iter()
            .map(|d| (d.code.as_str(), d.spans.len(), d.message.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "W4025",
                    3,
                    "'Old.make' is deprecated since 1.0.0. 'Old' is deprecated since 1.0.0."
                ),
                ("W4025", 2, "'Old' is deprecated since 1.0.0."),
                ("W4026", 2, "'Old' is experimental since 1.0.0."),
            ],
            "{diags:#?}"
        );
        let merged = &diags[0];
        assert_eq!(merged.spans[0].line, 3);
        assert_eq!(
            merged.spans[1..].iter().map(|s| s.line).collect::<Vec<_>>(),
            [2, 1],
            "each declaration is a secondary span"
        );
        assert_eq!(diags[1].spans[0].line, 4, "another path warns on its own");
    }
}
