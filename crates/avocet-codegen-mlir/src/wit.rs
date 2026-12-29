//! Automatic WASI 0.2 Component Model **WIT** (WebAssembly Interface Types) Generator & Verifier
//! (Week 38, RFC-0003 §4.2).
//!
//! Because Avocet's `pub struct`, `pub enum`, and `pub fn` signatures are pure value types
//! without raw pointers or explicit lifetimes, they project losslessly into WASI Component Model
//! WIT (`record`, `enum`, `variant`, `option`, `result`, `list`, `tuple`, `func`).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use avocet_hir::{HirEnum, HirEnumVariantKind, HirStruct, IMPL_FN, Ty, decode_symbol};
use avocet_mir::{MirFn, MirProgram, source_method_name};

/// Options controlling WIT package/interface/world generation.
#[derive(Clone, Debug)]
pub struct WitOptions {
    /// WIT package namespace (default: `"avocet"`).
    pub namespace: String,
    /// WIT package/world name (converted to kebab-case).
    pub package_name: String,
    /// Optional semver package version (default: `Some("0.1.0")`).
    pub version: Option<String>,
    /// Exported interface name (default: `"exports"`).
    pub interface_name: String,
}

impl WitOptions {
    pub fn for_module(module_name: &str) -> Self {
        Self {
            namespace: "avocet".to_string(),
            package_name: to_wit_ident(module_name),
            version: Some("0.1.0".to_string()),
            interface_name: "exports".to_string(),
        }
    }
}

/// Summary of generated WIT definitions for diagnostics and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WitGenerationReport {
    pub package_id: String,
    pub world_name: String,
    pub interface_name: String,
    pub records: Vec<String>,
    pub enums: Vec<String>,
    pub variants: Vec<String>,
    pub functions: Vec<String>,
    /// Unescaped WIT export names mapped to their original core functions.
    pub core_exports: BTreeMap<String, String>,
    /// Variant cases `(unescaped_variant_wit_name, case_index)` whose WIT record/tuple payload
    /// is stored inline in the Avocet enum box (struct variants and multi-element tuple variants).
    pub inline_variant_cases: BTreeSet<(String, usize)>,
    pub wit_text: String,
}

/// WIT reserved keywords that must be escaped with `%` when used as identifiers.
const WIT_KEYWORDS: &[&str] = &[
    "use",
    "type",
    "func",
    "u8",
    "u16",
    "u32",
    "u64",
    "s8",
    "s16",
    "s32",
    "s64",
    "f32",
    "f64",
    "char",
    "record",
    "resource",
    "own",
    "borrow",
    "flags",
    "variant",
    "enum",
    "union",
    "bool",
    "string",
    "option",
    "result",
    "future",
    "stream",
    "list",
    "tuple",
    "as",
    "from",
    "static",
    "interface",
    "world",
    "package",
    "import",
    "export",
    "include",
    "with",
];

/// The WIT identifier of the function or method that MIR calls `name`: `Item.lib--Named-label`
/// is `item-label`, and so is `lib--Named-label$impl$Item`.
pub(crate) fn wit_fn_ident(name: &str) -> String {
    if let Some((method, target)) = name.split_once(IMPL_FN) {
        let target = decode_symbol(target);
        return to_wit_ident(&format!("{target}.{}", source_method_name(method)));
    }
    match name.rsplit_once('-') {
        Some((owner, method)) => {
            let target = owner.rsplit_once('.').map_or("", |(target, _)| target);
            to_wit_ident(&format!("{target}.{method}"))
        }
        None => to_wit_ident(name),
    }
}

/// Converts an Avocet identifier (`PascalCase`, `snake_case`, or dotted) into a canonical
/// WIT `kebab-case` identifier, escaping WIT keywords with `%` if necessary.
pub fn to_wit_ident(raw: &str) -> String {
    if raw == "std.io.IoError" {
        return "std-io-error".to_string();
    }
    if raw == "std.url.Url" {
        return "std-url".to_string();
    }
    let mut out = String::with_capacity(raw.len() + 4);
    let mut prev_was_lower_or_digit = false;
    let mut prev_was_sep = true;

    for ch in raw.chars() {
        if ch == '.' || ch == '_' || ch == '-' || ch == ' ' || ch == '/' {
            if !prev_was_sep && !out.is_empty() {
                out.push('-');
                prev_was_sep = true;
            }
            prev_was_lower_or_digit = false;
        } else if ch.is_ascii_uppercase() {
            if prev_was_lower_or_digit && !prev_was_sep {
                out.push('-');
            }
            out.push(ch.to_ascii_lowercase());
            prev_was_lower_or_digit = false;
            prev_was_sep = false;
        } else if ch.is_ascii_alphanumeric() {
            if prev_was_sep && ch.is_ascii_digit() {
                // WIT requires a letter at the start of every hyphen-separated segment.
                out.push_str(if out.is_empty() { "item" } else { "n" });
            }
            out.push(ch.to_ascii_lowercase());
            prev_was_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
            prev_was_sep = false;
        }
    }

    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        out.push_str("item");
    }
    if WIT_KEYWORDS.contains(&out.as_str()) {
        format!("%{out}")
    } else {
        out
    }
}

/// Formats a WIT type spelling. [`generate_wit`] checks which types the canonical ABI supports.
pub fn ty_to_wit(ty: &Ty) -> String {
    match ty {
        Ty::Bool => "bool".to_string(),
        Ty::I8 => "s8".to_string(),
        Ty::I16 => "s16".to_string(),
        Ty::I32 => "s32".to_string(),
        Ty::I64 => "s64".to_string(),
        Ty::U8 => "u8".to_string(),
        Ty::U16 => "u16".to_string(),
        Ty::U32 => "u32".to_string(),
        Ty::U64 => "u64".to_string(),
        Ty::F32 => "f32".to_string(),
        Ty::F64 => "f64".to_string(),
        Ty::Str => "string".to_string(),
        Ty::List(inner) => format!("list<{}>", ty_to_wit(inner)),
        Ty::Map { key, value } => format!("list<tuple<{}, {}>>", ty_to_wit(key), ty_to_wit(value)),
        Ty::Tuple(elems) => {
            if elems.is_empty() {
                "tuple<>".to_string()
            } else {
                let parts: Vec<String> = elems.iter().map(ty_to_wit).collect();
                format!("tuple<{}>", parts.join(", "))
            }
        }
        Ty::Optional(inner) => format!("option<{}>", ty_to_wit(inner)),
        Ty::Result { ok, err } => match (ok.as_ref(), err.as_ref()) {
            (Ty::Unit, Ty::Unit) => "result".to_string(),
            (Ty::Unit, e) => format!("result<_, {}>", ty_to_wit(e)),
            (o, Ty::Unit) => format!("result<{}>", ty_to_wit(o)),
            (o, e) => format!("result<{}, {}>", ty_to_wit(o), ty_to_wit(e)),
        },
        Ty::Named { name, .. } => to_wit_ident(name),
        Ty::Unit | Ty::Error | Ty::Fn { .. } | Ty::Mut(_) => "s64".to_string(),
    }
}

/// An unsupported type or shape in an exported WIT declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WitExportError {
    pub declaration: String,
    pub span: avocet_diag::ByteSpan,
    pub message: String,
    /// The declaration exposes a private field, which is a choice to make and not a missing
    /// feature of the target.
    pub private_field: bool,
}

impl WitExportError {
    /// The declaration `name` uses `reason`, a type or a field that [`WitInterface`] rejects.
    fn uses(name: &str, span: avocet_diag::ByteSpan, reason: &str) -> Self {
        let private_field = reason.contains(PRIVATE_FIELD);
        let why = if private_field {
            "a WIT record cannot hide from the host"
        } else {
            "is unsupported by the WebAssembly component ABI"
        };
        Self {
            declaration: name.to_string(),
            span,
            message: format!("WIT export '{name}' uses {reason}, which {why}"),
            private_field,
        }
    }

    fn empty(name: &str, span: avocet_diag::ByteSpan, what: &str) -> Self {
        Self {
            declaration: name.to_string(),
            span,
            message: format!(
                "WIT export '{name}' is an empty {what}, which is unsupported by the WebAssembly component ABI"
            ),
            private_field: false,
        }
    }
}

const PRIVATE_FIELD: &str = "private field '";

/// A name emitted into one WIT namespace and its originating source declaration.
#[derive(Clone, Debug)]
pub struct WitNameOrigin {
    pub name: String,
    pub span: avocet_diag::ByteSpan,
    /// Defining module path for a foreign declaration (`None` for the entry module).
    pub module: Option<String>,
    /// Built-in declarations are synthesized in HIR and have no source byte span.
    pub builtin: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub struct WitNameCollision {
    pub wit_name: String,
    pub first: WitNameOrigin,
    pub second: WitNameOrigin,
}

fn builtin_name(name: &str) -> Option<&'static str> {
    match name {
        "std.io.IoError" => Some("std.io.IoError"),
        "std.url.Url" => Some("std.url.Url"),
        _ => None,
    }
}

fn is_exportable_foreign_struct(s: &HirStruct) -> bool {
    s.generic_params.is_empty()
        && !s.name.starts_with("c:")
        && !matches!(
            s.name.as_str(),
            "std.json.JsonError" | "std.process.ProcessOutput"
        )
        && (s.is_pub || builtin_name(&s.name).is_some())
}

/// Why `s` cannot be a WIT record: a record has no private fields, so a host could read and
/// forge them (RFC-0028).
fn private_field_reason(s: &HirStruct) -> Option<String> {
    let field = s.fields.iter().find(|f| !f.is_pub)?;
    Some(format!("{PRIVATE_FIELD}{}' of '{}'", field.name, s.name))
}

fn is_exportable_foreign_enum(e: &HirEnum) -> bool {
    e.generic_params.is_empty() && e.is_pub
}

fn foreign_module_name(qualified: &str) -> Option<String> {
    if builtin_name(qualified).is_some() {
        return None;
    }
    qualified.rsplit_once('.').map(|(m, _)| m.to_owned())
}

/// The exact set of entry-module and reachable foreign declarations emitted into WIT.
struct WitInterface<'a> {
    local_structs: Vec<&'a HirStruct>,
    direct_builtins: Vec<&'a HirStruct>,
    local_enums: Vec<&'a HirEnum>,
    foreign_structs: Vec<&'a HirStruct>,
    foreign_enums: Vec<&'a HirEnum>,
    functions: Vec<&'a MirFn>,
    methods: Vec<(&'a str, &'a MirFn)>,
    all_local_structs: BTreeMap<&'a str, &'a HirStruct>,
    all_local_enums: BTreeMap<&'a str, &'a HirEnum>,
    all_foreign_structs: BTreeMap<&'a str, &'a HirStruct>,
    all_foreign_enums: BTreeMap<&'a str, &'a HirEnum>,
    /// Named types `validate_ty` already accepted, keyed with its `skip_other_local_errors` mode.
    /// Without it, types that share fields are walked once per path (exponential in depth).
    accepted: RefCell<BTreeSet<(String, bool)>>,
}

impl<'a> WitInterface<'a> {
    fn from_program(program: &'a MirProgram) -> Self {
        let local_structs: Vec<&HirStruct> = program
            .structs
            .iter()
            .filter(|s| s.is_pub && s.generic_params.is_empty())
            .collect();
        let local_enums: Vec<&HirEnum> = program
            .enums
            .iter()
            .filter(|e| e.is_pub && e.generic_params.is_empty())
            .collect();
        let direct_builtins: Vec<&HirStruct> = program
            .imported_structs
            .iter()
            .filter(|s| s.is_pub && s.generic_params.is_empty() && builtin_name(&s.name).is_some())
            .collect();
        let functions: Vec<&MirFn> = program
            .functions
            .iter()
            .filter(|f| {
                f.sig.is_pub
                    && f.sig.generic_params.is_empty()
                    && !f.sig.is_synthesized()
                    && f.sig.name != "main"
            })
            .collect();
        let pub_type_names: BTreeSet<&str> = local_structs
            .iter()
            .map(|s| s.name.as_str())
            .chain(local_enums.iter().map(|e| e.name.as_str()))
            .collect();
        let mut methods = Vec::new();
        for imp in &program.impls {
            if !imp.generic_params.is_empty() {
                continue;
            }
            let Ty::Named { name, args } = &imp.target_type else {
                continue;
            };
            if !args.is_empty() || !pub_type_names.contains(name.as_str()) {
                continue;
            }
            for m in &imp.methods {
                if m.sig.is_pub && m.sig.generic_params.is_empty() {
                    methods.push((name.as_str(), m));
                }
            }
        }

        for f in program.functions.iter().filter(|f| f.sig.is_pub) {
            if let Some((_, target)) = f.sig.name.split_once(IMPL_FN)
                && let Some(name) = pub_type_names.get(decode_symbol(target).as_str())
                && f.sig.generic_params.is_empty()
            {
                methods.push((name, f));
            }
        }

        let all_local_structs: BTreeMap<&str, &HirStruct> = program
            .structs
            .iter()
            .map(|s| (s.name.as_str(), s))
            .collect();
        let all_local_enums: BTreeMap<&str, &HirEnum> =
            program.enums.iter().map(|e| (e.name.as_str(), e)).collect();
        let all_foreign_structs: BTreeMap<&str, &HirStruct> = program
            .imported_structs
            .iter()
            .map(|s| (s.name.as_str(), s))
            .collect();
        let all_foreign_enums: BTreeMap<&str, &HirEnum> = program
            .imported_enums
            .iter()
            .map(|e| (e.name.as_str(), e))
            .collect();

        let direct_builtin_names: BTreeSet<&str> =
            direct_builtins.iter().map(|s| s.name.as_str()).collect();
        struct Reach<'r, 'a> {
            pub_type_names: &'r BTreeSet<&'a str>,
            direct_builtin_names: &'r BTreeSet<&'a str>,
            all_foreign_structs: &'r BTreeMap<&'a str, &'a HirStruct>,
            all_foreign_enums: &'r BTreeMap<&'a str, &'a HirEnum>,
            visited: BTreeSet<&'a str>,
            structs: BTreeMap<&'a str, &'a HirStruct>,
            enums: BTreeMap<&'a str, &'a HirEnum>,
        }
        impl<'a> Reach<'_, 'a> {
            fn visit_ty(&mut self, ty: &Ty) {
                match ty {
                    Ty::List(inner) | Ty::Optional(inner) => self.visit_ty(inner),
                    Ty::Tuple(elems) => {
                        for elem in elems {
                            self.visit_ty(elem);
                        }
                    }
                    Ty::Result { ok, err } => {
                        for arm in [ok.as_ref(), err.as_ref()] {
                            if *arm != Ty::Unit {
                                self.visit_ty(arm);
                            }
                        }
                    }
                    Ty::Named { name, args } if args.is_empty() => {
                        if self.pub_type_names.contains(name.as_str())
                            || self.direct_builtin_names.contains(name.as_str())
                        {
                            return;
                        }
                        if let Some((&key, &s)) =
                            self.all_foreign_structs.get_key_value(name.as_str())
                            && is_exportable_foreign_struct(s)
                            && self.visited.insert(key)
                        {
                            self.structs.insert(key, s);
                            for field in &s.fields {
                                self.visit_ty(&field.ty);
                            }
                        } else if let Some((&key, &e)) =
                            self.all_foreign_enums.get_key_value(name.as_str())
                            && is_exportable_foreign_enum(e)
                            && self.visited.insert(key)
                        {
                            self.enums.insert(key, e);
                            for variant in &e.variants {
                                match &variant.kind {
                                    HirEnumVariantKind::Unit => {}
                                    HirEnumVariantKind::Tuple(tys) => {
                                        for t in tys {
                                            self.visit_ty(t);
                                        }
                                    }
                                    HirEnumVariantKind::Struct(fields) => {
                                        for field in fields {
                                            self.visit_ty(&field.ty);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let mut reach = Reach {
            pub_type_names: &pub_type_names,
            direct_builtin_names: &direct_builtin_names,
            all_foreign_structs: &all_foreign_structs,
            all_foreign_enums: &all_foreign_enums,
            visited: BTreeSet::new(),
            structs: BTreeMap::new(),
            enums: BTreeMap::new(),
        };

        for s in &local_structs {
            for field in &s.fields {
                reach.visit_ty(&field.ty);
            }
        }
        for e in &local_enums {
            for variant in &e.variants {
                match &variant.kind {
                    HirEnumVariantKind::Unit => {}
                    HirEnumVariantKind::Tuple(tys) => {
                        for t in tys {
                            reach.visit_ty(t);
                        }
                    }
                    HirEnumVariantKind::Struct(fields) => {
                        for field in fields {
                            reach.visit_ty(&field.ty);
                        }
                    }
                }
            }
        }
        for f in functions
            .iter()
            .copied()
            .chain(methods.iter().map(|(_, m)| *m))
        {
            for p in &f.sig.params {
                reach.visit_ty(&p.ty);
            }
            if f.sig.return_type != Ty::Unit {
                reach.visit_ty(&f.sig.return_type);
            }
        }

        let foreign_structs = reach.structs.into_values().collect();
        let foreign_enums = reach.enums.into_values().collect();

        Self {
            local_structs,
            direct_builtins,
            local_enums,
            foreign_structs,
            foreign_enums,
            functions,
            methods,
            all_local_structs,
            all_local_enums,
            all_foreign_structs,
            all_foreign_enums,
            accepted: RefCell::default(),
        }
    }

    fn exported_structs(&self) -> impl Iterator<Item = &'a HirStruct> + '_ {
        self.local_structs
            .iter()
            .copied()
            .chain(self.direct_builtins.iter().copied())
            .chain(self.foreign_structs.iter().copied())
    }

    fn exported_enums(&self) -> impl Iterator<Item = &'a HirEnum> + '_ {
        self.local_enums
            .iter()
            .copied()
            .chain(self.foreign_enums.iter().copied())
    }

    fn export_errors(&self) -> Vec<WitExportError> {
        let mut errors = Vec::new();
        let mut invalid_local: BTreeSet<&str> = BTreeSet::new();

        for s in &self.local_structs {
            if s.fields.is_empty() {
                errors.push(WitExportError::empty(&s.name, s.span, "record"));
                invalid_local.insert(s.name.as_str());
                continue;
            }
            let mut stack = vec![s.name.as_str()];
            let checked = private_field_reason(s).map_or(Ok(()), Err).and_then(|()| {
                s.fields
                    .iter()
                    .try_for_each(|f| self.validate_ty(&f.ty, &mut stack, &invalid_local, true))
            });
            if let Err(reason) = checked {
                errors.push(WitExportError::uses(&s.name, s.span, &reason));
                invalid_local.insert(s.name.as_str());
            }
        }

        for e in &self.local_enums {
            if e.variants.is_empty() {
                errors.push(WitExportError::empty(&e.name, e.span, "enum"));
                invalid_local.insert(e.name.as_str());
                continue;
            }
            let mut stack = vec![e.name.as_str()];
            if let Err(reason) = self.validate_enum_variants(e, &mut stack, &invalid_local, true) {
                errors.push(WitExportError::uses(&e.name, e.span, &reason));
                invalid_local.insert(e.name.as_str());
            }
        }

        for f in &self.functions {
            let mut stack = Vec::new();
            let ret = &f.sig.return_type;
            let types = f
                .sig
                .params
                .iter()
                .map(|p| &p.ty)
                .chain((*ret != Ty::Unit).then_some(ret));
            if let Err(reason) = types
                .into_iter()
                .try_for_each(|ty| self.validate_ty(ty, &mut stack, &invalid_local, false))
            {
                errors.push(WitExportError::uses(&f.sig.name, f.sig.span, &reason));
            }
        }

        for &(target, m) in &self.methods {
            let mut stack = Vec::new();
            let ret = &m.sig.return_type;
            let types = m
                .sig
                .params
                .iter()
                .filter(|p| !p.is_self)
                .map(|p| &p.ty)
                .chain((*ret != Ty::Unit).then_some(ret));
            if let Err(reason) = types
                .into_iter()
                .try_for_each(|ty| self.validate_ty(ty, &mut stack, &invalid_local, false))
            {
                let decl = format!("{target}.{}", source_method_name(&m.sig.name));
                errors.push(WitExportError::uses(&decl, m.sig.span, &reason));
            }
        }

        errors
    }

    fn validate_enum_variants(
        &self,
        e: &'a HirEnum,
        stack: &mut Vec<&'a str>,
        invalid_local: &BTreeSet<&str>,
        skip_other_local_errors: bool,
    ) -> Result<(), String> {
        for v in &e.variants {
            match &v.kind {
                HirEnumVariantKind::Unit => {}
                HirEnumVariantKind::Tuple(tys) => {
                    for ty in tys {
                        self.validate_ty(ty, stack, invalid_local, skip_other_local_errors)?;
                    }
                }
                HirEnumVariantKind::Struct(fields) => {
                    if fields.is_empty() {
                        return Err(format!("empty variant '{}.{}'", e.name, v.name));
                    }
                    for field in fields {
                        self.validate_ty(&field.ty, stack, invalid_local, skip_other_local_errors)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn validate_ty(
        &self,
        ty: &Ty,
        stack: &mut Vec<&'a str>,
        invalid_local: &BTreeSet<&str>,
        skip_other_local_errors: bool,
    ) -> Result<(), String> {
        match ty {
            Ty::Bool
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I64
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::F32
            | Ty::F64
            | Ty::Str => Ok(()),
            Ty::Map { .. } | Ty::Fn { .. } | Ty::Mut(_) | Ty::Unit | Ty::Error => {
                Err(format!("type '{ty}'"))
            }
            Ty::Tuple(elems) if elems.is_empty() => Err(format!("type '{ty}'")),
            Ty::Tuple(elems) => elems.iter().try_for_each(|e| {
                self.validate_ty(e, stack, invalid_local, skip_other_local_errors)
            }),
            Ty::List(inner) | Ty::Optional(inner) => {
                self.validate_ty(inner, stack, invalid_local, skip_other_local_errors)
            }
            Ty::Result { ok, err } => [ok.as_ref(), err.as_ref()]
                .into_iter()
                .filter(|arm| **arm != Ty::Unit)
                .try_for_each(|arm| {
                    self.validate_ty(arm, stack, invalid_local, skip_other_local_errors)
                }),
            Ty::Named { args, .. } if !args.is_empty() => Err(format!("type '{ty}'")),
            Ty::Named { name, .. } => {
                if stack.contains(&name.as_str()) {
                    return Err(format!("recursive type '{name}'"));
                }
                let key = (name.clone(), skip_other_local_errors);
                if invalid_local.contains(name.as_str()) || self.accepted.borrow().contains(&key) {
                    return Ok(());
                }
                self.validate_named(name, stack, invalid_local, skip_other_local_errors)?;
                self.accepted.borrow_mut().insert(key);
                Ok(())
            }
        }
    }

    fn validate_named(
        &self,
        name: &str,
        stack: &mut Vec<&'a str>,
        invalid_local: &BTreeSet<&str>,
        skip_other_local_errors: bool,
    ) -> Result<(), String> {
        if let Some((&key, &s)) = self.all_local_structs.get_key_value(name) {
            if !s.is_pub {
                return Err(format!("private type '{name}'"));
            }
            if !s.generic_params.is_empty() {
                return Err(format!("type '{name}'"));
            }
            if s.fields.is_empty() {
                return if skip_other_local_errors {
                    Ok(())
                } else {
                    Err(format!("empty record '{name}'"))
                };
            }
            stack.push(key);
            let res = s.fields.iter().try_for_each(|f| {
                self.validate_ty(&f.ty, stack, invalid_local, skip_other_local_errors)
            });
            stack.pop();
            return match res {
                Ok(()) => Ok(()),
                Err(e) if skip_other_local_errors && !e.starts_with("recursive type '") => Ok(()),
                Err(e) => Err(e),
            };
        }
        if let Some((&key, &e)) = self.all_local_enums.get_key_value(name) {
            if !e.is_pub {
                return Err(format!("private type '{name}'"));
            }
            if !e.generic_params.is_empty() {
                return Err(format!("type '{name}'"));
            }
            if e.variants.is_empty() {
                return if skip_other_local_errors {
                    Ok(())
                } else {
                    Err(format!("empty enum '{name}'"))
                };
            }
            stack.push(key);
            let res = self.validate_enum_variants(e, stack, invalid_local, skip_other_local_errors);
            stack.pop();
            return match res {
                Ok(()) => Ok(()),
                Err(err) if skip_other_local_errors && !err.starts_with("recursive type '") => {
                    Ok(())
                }
                Err(err) => Err(err),
            };
        }
        if let Some((&key, &s)) = self.all_foreign_structs.get_key_value(name) {
            if !is_exportable_foreign_struct(s) {
                if !s.is_pub
                    && builtin_name(&s.name).is_none()
                    && !s.name.starts_with("c:")
                    && !matches!(
                        s.name.as_str(),
                        "std.json.JsonError" | "std.process.ProcessOutput"
                    )
                {
                    return Err(format!("private type '{name}'"));
                }
                return Err(format!("type '{name}'"));
            }
            if s.fields.is_empty() {
                return Err(format!("empty record '{name}'"));
            }
            if let Some(reason) = private_field_reason(s) {
                return Err(reason);
            }
            stack.push(key);
            let res = s.fields.iter().try_for_each(|f| {
                self.validate_ty(&f.ty, stack, invalid_local, false)
                    .map_err(|r| {
                        if r.starts_with("recursive type '") {
                            r
                        } else {
                            format!("type '{name}' (field '{}' uses {r})", f.name)
                        }
                    })
            });
            stack.pop();
            return res;
        }
        if let Some((&key, &e)) = self.all_foreign_enums.get_key_value(name) {
            if !is_exportable_foreign_enum(e) {
                if !e.is_pub {
                    return Err(format!("private type '{name}'"));
                }
                return Err(format!("type '{name}'"));
            }
            if e.variants.is_empty() {
                return Err(format!("empty enum '{name}'"));
            }
            stack.push(key);
            let res = self
                .validate_enum_variants(e, stack, invalid_local, false)
                .map_err(|r| {
                    if r.starts_with("recursive type '") {
                        r
                    } else {
                        format!("type '{name}' ({r})")
                    }
                });
            stack.pop();
            return res;
        }
        Err(format!("type '{name}'"))
    }
}

/// Collects every unsupported type or shape in the entry module's exported WIT declarations,
/// anchored at the offending entry declaration's source span.
pub fn wit_export_errors(program: &MirProgram) -> Vec<WitExportError> {
    WitInterface::from_program(program).export_errors()
}

fn add_name(scope: &mut BTreeMap<String, Vec<WitNameOrigin>>, wit: String, origin: WitNameOrigin) {
    scope.entry(wit).or_default().push(origin);
}

fn collect_collisions(
    scope: BTreeMap<String, Vec<WitNameOrigin>>,
    out: &mut Vec<WitNameCollision>,
) {
    for (wit_name, names) in scope {
        for i in 0..names.len() {
            for j in i + 1..names.len() {
                out.push(WitNameCollision {
                    wit_name: wit_name.clone(),
                    first: names[i].clone(),
                    second: names[j].clone(),
                });
            }
        }
    }
}

fn origin(name: &str, span: avocet_diag::ByteSpan, module: Option<String>) -> WitNameOrigin {
    WitNameOrigin {
        name: name.to_owned(),
        span,
        module,
        builtin: None,
    }
}

/// Collect collisions using exactly the same names and export filters as WIT emission.
pub fn wit_name_collisions(program: &MirProgram) -> Vec<WitNameCollision> {
    let iface = WitInterface::from_program(program);
    let mut out = Vec::new();
    let mut interface = BTreeMap::new();
    for s in iface.exported_structs() {
        let builtin = builtin_name(&s.name);
        let module = foreign_module_name(&s.name);
        let mut o = origin(&s.name, s.span, module.clone());
        o.builtin = builtin;
        add_name(&mut interface, to_wit_ident(&s.name), o);
        let mut fields = BTreeMap::new();
        for f in &s.fields {
            let mut o = origin(&f.name, f.span, module.clone());
            o.builtin = builtin;
            add_name(&mut fields, to_wit_ident(&f.name), o);
        }
        collect_collisions(fields, &mut out);
    }
    for e in iface.exported_enums() {
        let module = foreign_module_name(&e.name);
        let ename = to_wit_ident(&e.name);
        add_name(
            &mut interface,
            ename.clone(),
            origin(&e.name, e.span, module.clone()),
        );
        let mut variants = BTreeMap::new();
        for v in &e.variants {
            let vname = to_wit_ident(&v.name);
            add_name(
                &mut variants,
                vname.clone(),
                origin(&v.name, v.span, module.clone()),
            );
            if let HirEnumVariantKind::Struct(fields) = &v.kind {
                let payload = format!(
                    "{}-{}-payload",
                    ename.trim_start_matches('%'),
                    vname.trim_start_matches('%')
                );
                add_name(
                    &mut interface,
                    payload,
                    origin(&format!("{}.{}", e.name, v.name), v.span, module.clone()),
                );
                let mut names = BTreeMap::new();
                for f in fields {
                    add_name(
                        &mut names,
                        to_wit_ident(&f.name),
                        origin(&f.name, f.span, module.clone()),
                    );
                }
                collect_collisions(names, &mut out);
            }
        }
        collect_collisions(variants, &mut out);
    }
    let mut add_function = |f: &MirFn, target: Option<&str>| {
        let source_name = source_method_name(&f.sig.name);
        let name = target.map_or_else(|| source_name.to_owned(), |t| format!("{t}_{source_name}"));
        let original = program
            .functions
            .iter()
            .chain(program.impls.iter().flat_map(|imp| imp.methods.iter()))
            .find(|template| {
                template.sig.span == f.sig.span && !template.sig.generic_params.is_empty()
            })
            .map_or(source_name, |template| {
                source_method_name(&template.sig.name)
            });
        let declaration = target.map_or_else(|| original.to_owned(), |t| format!("{t}.{original}"));
        add_name(
            &mut interface,
            to_wit_ident(&name),
            origin(&declaration, f.sig.span, None),
        );
        let mut params = BTreeMap::new();
        for p in &f.sig.params {
            let wname = if target.is_some() && p.is_self {
                "self-val".to_string()
            } else {
                to_wit_ident(&p.name)
            };
            add_name(&mut params, wname, origin(&p.name, p.span, None));
        }
        collect_collisions(params, &mut out);
    };
    for f in &iface.functions {
        add_function(f, None);
    }
    for &(target, m) in &iface.methods {
        add_function(m, Some(target));
    }
    collect_collisions(interface, &mut out);
    out
}

/// Generates a complete, verified WASI 0.2 Component Model WIT specification from `program`.
pub fn generate_wit(
    program: &MirProgram,
    options: &WitOptions,
) -> Result<WitGenerationReport, String> {
    let iface = WitInterface::from_program(program);
    let export_errors = iface.export_errors();
    if !export_errors.is_empty() {
        return Err(export_errors
            .into_iter()
            .map(|e| e.message)
            .collect::<Vec<_>>()
            .join("\n"));
    }
    let collisions = wit_name_collisions(program);
    if !collisions.is_empty() {
        return Err(format!(
            "WIT name collision: {}",
            collisions
                .iter()
                .map(|c| c.wit_name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let pkg_name = to_wit_ident(&options.package_name);
    let iface_name = to_wit_ident(&options.interface_name);
    let world_name = pkg_name.clone();
    let package_id = match &options.version {
        Some(ver) => format!("{}:{pkg_name}@{ver}", options.namespace),
        None => format!("{}:{pkg_name}", options.namespace),
    };

    let mut records = Vec::new();
    let mut enums = Vec::new();
    let mut variants = Vec::new();
    let mut functions = Vec::new();
    let mut core_exports = BTreeMap::new();
    let mut inline_variant_cases = BTreeSet::new();
    let mut record_export = |wit_name: String, core_name: &str| {
        core_exports.insert(
            wit_name.trim_start_matches('%').to_owned(),
            core_name.to_owned(),
        );
        functions.push(wit_name);
    };

    let mut out = String::new();
    let _ = writeln!(
        out,
        "// Auto-generated by Avocet WASM Component Model backend (RFC-0003 §4.2)"
    );
    let _ = writeln!(out, "package {package_id};\n");
    let _ = writeln!(out, "interface {iface_name} {{");

    // 1. Export all entry-module `pub struct`, direct stdlib records, and reachable foreign structs.
    for s in iface.exported_structs() {
        emit_wit_record(&mut out, s, &mut records);
    }

    // 2. Export all entry-module `pub enum` and reachable foreign enums.
    for e in iface.exported_enums() {
        emit_wit_enum_or_variant(
            &mut out,
            e,
            &mut records,
            &mut enums,
            &mut variants,
            &mut inline_variant_cases,
        );
    }

    // 3. Export all non-generic `pub fn` declarations (excluding entry-point `main`).
    for f in &iface.functions {
        record_export(emit_wit_func(&mut out, f), &f.cfg.name);
    }

    // 4. Export public inherent methods on `pub struct` / `pub enum` as `<type>-<method>` funcs.
    for &(target_name, m) in &iface.methods {
        record_export(emit_wit_method(&mut out, target_name, m), &m.cfg.name);
    }

    out.push_str("}\n\n");
    let _ = writeln!(out, "world {world_name} {{");
    let _ = writeln!(out, "    export {iface_name};");
    out.push_str("}\n");

    verify_wit(&out)?;

    Ok(WitGenerationReport {
        package_id,
        world_name,
        interface_name: iface_name,
        records,
        enums,
        variants,
        functions,
        core_exports,
        inline_variant_cases,
        wit_text: out,
    })
}

fn emit_wit_record(out: &mut String, s: &HirStruct, records: &mut Vec<String>) {
    let wname = to_wit_ident(&s.name);
    records.push(wname.clone());
    for inv in &s.invariants {
        let raw = inv.raw_text.trim();
        let body = raw.strip_prefix("invariant").map(str::trim).unwrap_or(raw);
        let _ = writeln!(out, "    /// invariant {body}");
    }
    let _ = writeln!(out, "    record {wname} {{");
    for field in &s.fields {
        let _ = writeln!(
            out,
            "        {}: {},",
            to_wit_ident(&field.name),
            ty_to_wit(&field.ty)
        );
    }
    out.push_str("    }\n\n");
}

fn emit_wit_enum_or_variant(
    out: &mut String,
    e: &HirEnum,
    records: &mut Vec<String>,
    enums: &mut Vec<String>,
    variants: &mut Vec<String>,
    inline_variant_cases: &mut BTreeSet<(String, usize)>,
) {
    let wname = to_wit_ident(&e.name);
    let all_unit = e
        .variants
        .iter()
        .all(|v| matches!(v.kind, HirEnumVariantKind::Unit));

    if all_unit {
        enums.push(wname.clone());
        let _ = writeln!(out, "    enum {wname} {{");
        for v in &e.variants {
            let _ = writeln!(out, "        {},", to_wit_ident(&v.name));
        }
        out.push_str("    }\n\n");
        return;
    }

    // Emit auxiliary payload records for struct-like enum variants before the variant itself.
    let mut struct_variant_records: Vec<(String, String)> = Vec::new();
    for v in &e.variants {
        if let HirEnumVariantKind::Struct(fields) = &v.kind {
            let rec_name = format!(
                "{}-{}-payload",
                wname.trim_start_matches('%'),
                to_wit_ident(&v.name).trim_start_matches('%')
            );
            records.push(rec_name.clone());
            let _ = writeln!(out, "    record {rec_name} {{");
            for f in fields {
                let _ = writeln!(
                    out,
                    "        {}: {},",
                    to_wit_ident(&f.name),
                    ty_to_wit(&f.ty)
                );
            }
            out.push_str("    }\n\n");
            struct_variant_records.push((v.name.clone(), rec_name));
        }
    }

    let unescaped_variant = wname.trim_start_matches('%').to_owned();
    variants.push(wname.clone());
    let _ = writeln!(out, "    variant {wname} {{");
    for (case_idx, v) in e.variants.iter().enumerate() {
        let vname = to_wit_ident(&v.name);
        match &v.kind {
            HirEnumVariantKind::Unit => {
                let _ = writeln!(out, "        {vname},");
            }
            HirEnumVariantKind::Tuple(tys) if tys.len() == 1 => {
                let _ = writeln!(out, "        {vname}({}),", ty_to_wit(&tys[0]));
            }
            HirEnumVariantKind::Tuple(tys) => {
                inline_variant_cases.insert((unescaped_variant.clone(), case_idx));
                let parts: Vec<String> = tys.iter().map(ty_to_wit).collect();
                let _ = writeln!(out, "        {vname}(tuple<{}>),", parts.join(", "));
            }
            HirEnumVariantKind::Struct(_) => {
                inline_variant_cases.insert((unescaped_variant.clone(), case_idx));
                let rec = struct_variant_records
                    .iter()
                    .find(|(vn, _)| vn == &v.name)
                    .map(|(_, r)| r.as_str())
                    .unwrap_or("s64");
                let _ = writeln!(out, "        {vname}({rec}),");
            }
        }
    }
    out.push_str("    }\n\n");
}

fn emit_wit_func(out: &mut String, f: &MirFn) -> String {
    let wname = to_wit_ident(&f.sig.name);
    for ct in &f.sig.contract_texts {
        let _ = writeln!(out, "    /// {}", ct.trim());
    }
    let mut params = Vec::with_capacity(f.sig.params.len());
    let mut mut_return_tys = Vec::new();
    for p in &f.sig.params {
        let pty = ty_to_wit(&p.ty);
        params.push(format!("{}: {pty}", to_wit_ident(&p.name)));
        if p.is_mut {
            mut_return_tys.push(pty);
        }
    }
    let ret_part = format_wit_return(&f.sig.return_type, &mut_return_tys);
    let _ = writeln!(out, "    {wname}: func({}){ret_part};", params.join(", "));
    wname
}

fn emit_wit_method(out: &mut String, target_name: &str, m: &MirFn) -> String {
    let wname = to_wit_ident(&format!(
        "{target_name}_{}",
        source_method_name(&m.sig.name)
    ));
    for ct in &m.sig.contract_texts {
        let _ = writeln!(out, "    /// {}", ct.trim());
    }
    let mut params = Vec::with_capacity(m.sig.params.len());
    let mut mut_return_tys = Vec::new();
    for p in &m.sig.params {
        let pty = if p.is_self {
            to_wit_ident(target_name)
        } else {
            ty_to_wit(&p.ty)
        };
        let pname = if p.is_self {
            "self-val".to_string()
        } else {
            to_wit_ident(&p.name)
        };
        params.push(format!("{pname}: {pty}"));
        if p.is_mut {
            mut_return_tys.push(pty);
        }
    }
    let ret_part = format_wit_return(&m.sig.return_type, &mut_return_tys);
    let _ = writeln!(out, "    {wname}: func({}){ret_part};", params.join(", "));
    wname
}

fn format_wit_return(ret_ty: &Ty, mut_return_tys: &[String]) -> String {
    let mut all = Vec::new();
    if *ret_ty != Ty::Unit {
        all.push(ty_to_wit(ret_ty));
    }
    all.extend(mut_return_tys.iter().cloned());
    match all.len() {
        0 => String::new(),
        1 => format!(" -> {}", all[0]),
        _ => format!(" -> tuple<{}>", all.join(", ")),
    }
}

/// Parses and resolves the generated WIT package, including its interface and world.
pub fn verify_wit(wit: &str) -> Result<(), String> {
    let mut resolve = wit_parser::Resolve::default();
    let id = resolve
        .push_str("avocet.wit", wit)
        .map_err(|error| format!("WIT verify error: {error:#}"))?;
    let package = &resolve.packages[id];
    if package.interfaces.is_empty() {
        return Err("WIT verify error: missing `interface` declaration".to_string());
    }
    if package.worlds.is_empty() {
        return Err("WIT verify error: missing `world` declaration".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_wit_ident_preserves_local_and_builtins_and_qualifies_foreign_paths() {
        assert_eq!(to_wit_ident("Out"), "out");
        assert_eq!(to_wit_ident("PartA"), "part-a");
        assert_eq!(to_wit_ident("get_part"), "get-part");
        assert_eq!(to_wit_ident("result"), "%result");
        assert_eq!(to_wit_ident("std.io.IoError"), "std-io-error");
        assert_eq!(to_wit_ident("std.url.Url"), "std-url");
        assert_eq!(to_wit_ident("lib.Out"), "lib-out");
        assert_eq!(to_wit_ident("a.Item"), "a-item");
        assert_eq!(to_wit_ident("b.Item"), "b-item");
        assert_eq!(to_wit_ident("geo.shapes.Sq"), "geo-shapes-sq");
        assert_eq!(to_wit_ident("my_pkg.OrderItem"), "my-pkg-order-item");
        assert_eq!(to_wit_ident("m.result"), "m-result");
    }
}
