use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use avocet_diag::{
    ByteSpan, Diagnostic, DiagnosticSpan, ErrorCode, SourceFile, SpanRole, build_type_mismatch,
};
use avocet_parser as ast;

use crate::exhaustiveness::{EnumShape, VariantPatternShape, check_match_exhaustiveness};

use crate::attributes::{self, ApiKey, ApiStatusTable, ApiUse, ApiUseKind};
use crate::const_eval::{ConstVal, const_order, eval_const_expr};
use crate::hir::{
    BindingOrigin, EnumId, FnId, FnSig, HirBlock, HirCallee, HirConst, HirContract, HirEnum,
    HirEnumVariant, HirEnumVariantKind, HirExpr, HirExprKind, HirFn, HirImpl, HirIterationPlan,
    HirLambdaParam, HirMapEntry, HirMatchArm, HirParam, HirPattern, HirPatternKind, HirProgram,
    HirRange, HirStmt, HirStringPart, HirStruct, HirStructField, HirStructLitField, HirTest,
    HirTrait, HirUse, IMPL_FN, ImplFn, LocalId, LocalInfo, StructId, TraitId, TraitMethodContracts,
    TypeBound,
};
use crate::infer::{classify_type_mismatch_fix, unify_branch_types};
use crate::modules::{ExportedTraitImpl, ModuleExport, ModuleRegistry};
use crate::ty::{Ty, encode_symbol, is_std_type};
use avocet_parser::attributes::AttrTarget;

mod async_calls;
pub(crate) mod contract_calls;
mod core_methods;
mod ffi;
mod invariants;
mod public_api;
mod py;
mod std_json;
mod std_sys;
mod std_tensor;
mod trait_contracts;

use trait_contracts::ConditionFns;

#[derive(Clone, Debug)]
struct ConstSymbol {
    ty: Ty,
    decl_span: ByteSpan,
}

#[derive(Clone, Debug)]
struct StructFieldMeta {
    /// Whether every module can name the field (RFC-0028). Always true for a variant field.
    is_pub: bool,
    name: String,
    ty: Ty,
    has_default: bool,
    span: ByteSpan,
}

impl StructFieldMeta {
    /// Whether the module being checked can name this field of the struct `type_name`. A type of
    /// another module is named with its module (`h.Counter`), a type of this module without.
    fn is_accessible(&self, type_name: &str) -> bool {
        self.is_pub || !type_name.contains('.')
    }
}

impl From<&HirStructField> for StructFieldMeta {
    fn from(field: &HirStructField) -> Self {
        Self {
            is_pub: field.is_pub,
            name: field.name.clone(),
            ty: field.ty.clone(),
            has_default: field.default.is_some(),
            span: field.span,
        }
    }
}

#[derive(Clone, Debug)]
struct StructMeta {
    id: StructId,
    name: String,
    generic_params: Vec<String>,
    fields: Vec<StructFieldMeta>,
    span: ByteSpan,
}

#[derive(Clone, Debug)]
enum EnumVariantMetaKind {
    Unit,
    Tuple(Vec<Ty>),
    Struct(Vec<StructFieldMeta>),
}

impl EnumVariantMetaKind {
    /// The payload types of an instance of a generic enum (`T` → `i64` in `Maybe<i64>`).
    fn substitute(self, subst: &HashMap<String, Ty>) -> Self {
        if subst.is_empty() {
            return self;
        }
        match self {
            Self::Unit => Self::Unit,
            Self::Tuple(tys) => Self::Tuple(tys.iter().map(|t| t.substitute(subst)).collect()),
            Self::Struct(fields) => Self::Struct(
                fields
                    .into_iter()
                    .map(|f| StructFieldMeta {
                        ty: f.ty.substitute(subst),
                        ..f
                    })
                    .collect(),
            ),
        }
    }
}

#[derive(Clone, Debug)]
struct EnumVariantMeta {
    name: String,
    kind: EnumVariantMetaKind,
    span: ByteSpan,
}

#[derive(Clone, Debug)]
struct EnumMeta {
    id: EnumId,
    name: String,
    generic_params: Vec<String>,
    variants: Vec<EnumVariantMeta>,
    span: ByteSpan,
}

#[derive(Clone, Debug)]
struct TraitMeta {
    id: TraitId,
    is_pub: bool,
    name: String,
    generic_params: Vec<String>,
    methods: Vec<FnSig>,
    contracts: Vec<TraitMethodContracts>,
    span: ByteSpan,
}

#[derive(Clone, Debug)]
struct TypeUse {
    ty: Ty,
    span: ByteSpan,
    /// The type of a constructed value instead of a written one.
    is_value: bool,
}

#[derive(Clone, Debug)]
struct MethodMeta {
    is_pub: bool,
    module: Option<String>,
    /// Canonical name of the implemented trait, if this is a trait impl method.
    trait_name: Option<String>,
    impl_generic_params: Vec<String>,
    target_type: Ty,
    sig: FnSig,
    /// The function that a call uses instead of a method of the type (see
    /// [`HirImpl::functions`]).
    function: Option<HirCallee>,
}

impl MethodMeta {
    fn has_self(&self) -> bool {
        self.sig.params.first().is_some_and(|p| p.is_self)
    }

    /// The owner of the functions for the defaults of the parameters, as `module` exports them.
    fn defaults_in(&self, module: &str) -> DefaultSource {
        let ty = self.target_type.method_owner();
        DefaultSource::Imported {
            owner: match &self.function {
                Some(HirCallee::ImportedFunction { name, .. }) => name.clone(),
                _ => format!(
                    "{}${}",
                    ty.strip_prefix(&format!("{module}.")).unwrap_or(&ty),
                    self.sig.name
                ),
            },
            module: module.to_string(),
        }
    }

    /// Whether the method belongs to values of type `ty`.
    fn applies_to(&self, ty: &Ty) -> bool {
        Ty::match_target(&self.target_type, &self.impl_generic_params, ty).is_some()
    }

    /// The callee and arguments of `receiver.method(args)`.
    fn call(
        &self,
        receiver: HirExpr,
        param_muts: Vec<bool>,
        mut args: Vec<HirExpr>,
    ) -> (HirCallee, Vec<HirExpr>) {
        if let Some(function) = &self.function {
            args.insert(0, receiver);
            return (function.clone(), args);
        }
        let is_mut_self = self
            .sig
            .params
            .first()
            .is_some_and(|p| p.is_self && p.is_mut);
        let callee = HirCallee::Method {
            receiver: Box::new(receiver),
            method: self.sig.name.clone(),
            trait_name: self.trait_name.clone(),
            is_mut_self,
            param_muts,
        };
        (callee, args)
    }
}

pub(crate) struct Lowerer<'a> {
    source: &'a SourceFile,
    registry: Option<&'a ModuleRegistry>,
    imports: Vec<HirUse>,
    import_aliases: HashMap<String, (String, ByteSpan)>,
    /// Aliases of `use` declarations whose module was not found. The `use` is reported once;
    /// uses of the alias are not reported again.
    unresolved_imports: HashSet<String>,
    fn_sigs: Vec<FnSig>,
    fn_map: HashMap<String, FnId>,
    const_map: HashMap<String, ConstSymbol>,
    const_values: HashMap<ByteSpan, ConstVal>,
    structs: Vec<StructMeta>,
    struct_map: HashMap<String, StructId>,
    enums: Vec<EnumMeta>,
    enum_map: HashMap<String, EnumId>,
    traits: Vec<TraitMeta>,
    trait_map: HashMap<String, TraitId>,
    type_methods: HashMap<String, Vec<MethodMeta>>,
    trait_impls: Vec<ExportedTraitImpl>,
    /// The functions of each `impl` block in source order (see [`HirImpl::functions`]).
    impl_functions: Vec<Vec<Option<FnId>>>,
    current_self_ty: Option<Ty>,
    /// RFC-0004 scanned C headers keyed by foreign module path (`c:sqlite3.h`).
    foreign_headers: HashMap<String, avocet_ffi::CHeader>,
    /// Extra C include directories for `use c "header.h"` resolution.
    c_include_dirs: Vec<std::path::PathBuf>,
    /// Explicit C preprocessor / ABI target; unset means host.
    c_target: Option<String>,
    /// C prototypes referenced by calls, per foreign module (Week 42 codegen imports).
    foreign_used: HashMap<String, std::collections::BTreeMap<String, avocet_ffi::CFnSig>>,
    /// FFI-6: the records of C structs that cross the FFI boundary by value, by their Avocet
    /// names (`c:point.h.Point`), and their C layouts per foreign module.
    c_structs: std::collections::BTreeMap<String, HirStruct>,
    c_struct_layouts: HashMap<String, std::collections::BTreeMap<String, avocet_ffi::CStruct>>,
    /// `.pyi` stubs for `use py` imports (created on the first Python import).
    py_stubs: Option<avocet_ffi::PyStubSet>,
    /// Declared parameter defaults (`p: T = expr`) keyed by `(function name, parameter span)`;
    /// a call that omits trailing arguments gets these expressions checked in their place.
    param_defaults: HashMap<(String, ByteSpan), ast::Expr>,
    /// Declared field defaults of this module's structs and struct variants, keyed by
    /// `(Struct or Enum.Variant, field)`; a literal that omits the field gets it checked in place.
    field_defaults: HashMap<(String, String), ast::Expr>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    uses_json: bool,
    uses_io_error: bool,
    uses_process_output: bool,
    uses_url: bool,
    pub(crate) definitions: Option<Vec<crate::Definition>>,
    type_definitions: HashMap<String, ByteSpan>,
    generic_scopes: Vec<(ByteSpan, Vec<ast::Ident>)>,
    /// See [`HirProgram::type_bounds`].
    type_bounds: BTreeMap<String, Vec<TypeBound>>,
    /// The generic types this module writes, and those of the values it constructs, checked
    /// against their declared bounds once every implementation is known.
    type_uses: Vec<TypeUse>,
    /// How many type parameters each struct and enum of this module declares.
    type_arities: HashMap<String, usize>,
    /// `@deprecated` / `@experimental` status of this module's declarations (RFC-0020).
    api_status: ApiStatusTable,
    /// Spans of function and method declarations with a valid `@inline`.
    inline_decls: HashSet<ByteSpan>,
    /// References to declarations with a status, merged into diagnostics at the end.
    api_uses: Vec<ApiUse>,
    /// Concrete equality plans produced while checking equality expressions.
    value_eq_plans: HashMap<ByteSpan, crate::value_eq::ValueEqPlan>,
    /// Typed equality requirements, including generic sites deferred to monomorphization.
    value_eq_requirements: HashMap<ByteSpan, crate::value_eq::ValueEqRequirement>,
}

impl<'a> Lowerer<'a> {
    pub(crate) fn new(source: &'a SourceFile, registry: Option<&'a ModuleRegistry>) -> Self {
        Self {
            source,
            registry,
            imports: Vec::new(),
            param_defaults: HashMap::new(),
            field_defaults: HashMap::new(),
            import_aliases: HashMap::new(),
            unresolved_imports: HashSet::new(),
            fn_sigs: Vec::new(),
            fn_map: HashMap::new(),
            const_map: HashMap::new(),
            const_values: HashMap::new(),
            structs: Vec::new(),
            struct_map: HashMap::new(),
            enums: Vec::new(),
            enum_map: HashMap::new(),
            traits: Vec::new(),
            trait_map: HashMap::new(),
            type_methods: HashMap::new(),
            trait_impls: Vec::new(),
            impl_functions: Vec::new(),
            current_self_ty: None,
            foreign_headers: HashMap::new(),
            c_include_dirs: Vec::new(),
            c_target: None,
            foreign_used: HashMap::new(),
            c_structs: std::collections::BTreeMap::new(),
            c_struct_layouts: HashMap::new(),
            py_stubs: None,
            diagnostics: Vec::new(),
            uses_json: false,
            uses_io_error: false,
            uses_process_output: false,
            uses_url: false,
            definitions: None,
            type_definitions: HashMap::new(),
            generic_scopes: Vec::new(),
            type_bounds: BTreeMap::new(),
            type_uses: Vec::new(),
            type_arities: HashMap::new(),
            api_status: ApiStatusTable::new(),
            inline_decls: HashSet::new(),
            api_uses: Vec::new(),
            value_eq_plans: HashMap::new(),
            value_eq_requirements: HashMap::new(),
        }
    }

    pub(crate) fn enable_definitions(&mut self, program: &ast::Program) {
        self.definitions = Some(Vec::new());
        for item in &program.items {
            if let ast::Item::Struct(ast::StructDecl { name, .. })
            | ast::Item::Enum(ast::EnumDecl { name, .. }) = item
            {
                self.type_definitions
                    .entry(name.name.clone())
                    .or_insert(name.span);
            }
        }
    }

    /// Records where each generic parameter is in scope, so a type name that is a generic
    /// parameter is not taken for a declaration of the same name.
    fn collect_generic_scopes(&mut self, program: &ast::Program) {
        for item in &program.items {
            let (span, params) = match item {
                ast::Item::Struct(item) => (item.span, &item.generic_params),
                ast::Item::Enum(item) => (item.span, &item.generic_params),
                ast::Item::Trait(item) => {
                    for method in &item.methods {
                        self.add_generic_scope(method.span, &method.generic_params);
                    }
                    (item.span, &item.generic_params)
                }
                ast::Item::Impl(item) => {
                    for method in &item.methods {
                        self.add_generic_scope(method.span, &method.generic_params);
                    }
                    (item.span, &item.generic_params)
                }
                ast::Item::Fn(item) => (item.span, &item.generic_params),
                _ => continue,
            };
            self.add_generic_scope(span, params);
        }
    }

    fn add_generic_scope(&mut self, span: ByteSpan, params: &[ast::Ident]) {
        if !params.is_empty() {
            self.generic_scopes.push((span, params.to_vec()));
        }
    }

    fn record_named_type(&mut self, ident: &ast::Ident) {
        let is_generic_param = self.generic_scopes.iter().any(|(scope, params)| {
            (scope.start..scope.end).contains(&ident.span.start)
                && params.iter().any(|param| param.name == ident.name)
        });
        if !is_generic_param {
            // Statuses are collected before any type is resolved, so a type declared later in
            // the file is found too.
            self.record_api_use(ident.span, None, &ApiKey::Type(ident.name.clone()));
            self.record_api_use(ident.span, None, &ApiKey::Trait(ident.name.clone()));
        }
        let generic = self.generic_scopes.iter().find_map(|(scope, params)| {
            if (scope.start..scope.end).contains(&ident.span.start) {
                params
                    .iter()
                    .find(|param| param.name == ident.name)
                    .map(|param| param.span)
            } else {
                None
            }
        });
        if let Some(span) = generic.or_else(|| self.type_definitions.get(&ident.name).copied()) {
            self.record_definition(ident.span, None, span);
        }
    }

    /// Validates every declaration attribute once (RFC-0020) and records the resulting inline
    /// hints and API status before any body refers to a declaration.
    fn collect_attributes(&mut self, program: &ast::Program) {
        for item in &program.items {
            match item {
                ast::Item::Fn(f) => {
                    self.apply_attributes(&f.attrs, AttrTarget::Function, &f.name, f.span, |n| {
                        ApiKey::Fn(n.to_string())
                    });
                }
                ast::Item::ExternFn(f) => {
                    let sig = &f.signature;
                    self.apply_attributes(
                        &sig.attrs,
                        AttrTarget::ExternFn,
                        &sig.name,
                        f.span,
                        |n| ApiKey::ExternFn(n.to_string()),
                    );
                }
                ast::Item::Struct(st) => {
                    self.apply_attributes(&st.attrs, AttrTarget::Struct, &st.name, st.span, |n| {
                        ApiKey::Type(n.to_string())
                    });
                    for field in &st.fields {
                        self.reject_attributes(&field.attrs, AttrTarget::StructField, &field.name);
                    }
                }
                ast::Item::Enum(e) => {
                    self.apply_attributes(&e.attrs, AttrTarget::Enum, &e.name, e.span, |n| {
                        ApiKey::Type(n.to_string())
                    });
                    for variant in &e.variants {
                        self.reject_attributes(
                            &variant.attrs,
                            AttrTarget::EnumVariant,
                            &variant.name,
                        );
                        if let ast::EnumVariantKind::Struct(fields) = &variant.kind {
                            for field in fields {
                                self.reject_attributes(
                                    &field.attrs,
                                    AttrTarget::StructField,
                                    &field.name,
                                );
                            }
                        }
                    }
                }
                ast::Item::Trait(t) => {
                    self.apply_attributes(&t.attrs, AttrTarget::Trait, &t.name, t.span, |n| {
                        ApiKey::Trait(n.to_string())
                    });
                    for m in &t.methods {
                        let display = ast::Ident {
                            name: format!("{}.{}", t.name.name, m.name.name),
                            span: m.name.span,
                        };
                        let (tr, name) = (t.name.name.clone(), m.name.name.clone());
                        self.apply_attributes(
                            &m.attrs,
                            AttrTarget::TraitMethod,
                            &display,
                            m.span,
                            |_| ApiKey::TraitMethod { tr, name },
                        );
                    }
                }
                ast::Item::Impl(imp) => {
                    self.reject_attributes(
                        &imp.attrs,
                        AttrTarget::Impl,
                        &ast::Ident {
                            name: "impl".to_string(),
                            span: imp.span,
                        },
                    );
                    let ty_name = match &imp.target_type.kind {
                        ast::TypeKind::Named { path, .. } => path
                            .segments
                            .last()
                            .map_or_else(String::new, |s| s.name.clone()),
                        _ => String::new(),
                    };
                    let target = if imp.trait_path.is_some() {
                        AttrTarget::TraitImplMethod
                    } else {
                        AttrTarget::InherentMethod
                    };
                    for m in &imp.methods {
                        let display = ast::Ident {
                            name: format!("{ty_name}.{}", m.name.name),
                            span: m.name.span,
                        };
                        let (ty, name) = (ty_name.clone(), m.name.name.clone());
                        self.apply_attributes(&m.attrs, target, &display, m.span, |_| {
                            ApiKey::Method { ty, name }
                        });
                    }
                }
                ast::Item::Const(c) => {
                    self.apply_attributes(&c.attrs, AttrTarget::Const, &c.name, c.span, |n| {
                        ApiKey::Const(n.to_string())
                    });
                }
                ast::Item::Use(u) => {
                    let name = u.alias.clone().unwrap_or_else(|| ast::Ident {
                        name: "use".to_string(),
                        span: u.span,
                    });
                    self.reject_attributes(&u.attrs, AttrTarget::Use, &name);
                }
                ast::Item::Test(t) => {
                    self.reject_attributes(
                        &t.attrs,
                        AttrTarget::Test,
                        &ast::Ident {
                            name: t.name.clone(),
                            span: t.name_span,
                        },
                    );
                }
            }
        }
    }

    fn apply_attributes(
        &mut self,
        attrs: &[ast::Attribute],
        target: AttrTarget,
        name: &ast::Ident,
        decl_span: ByteSpan,
        key: impl FnOnce(&str) -> ApiKey,
    ) {
        if attrs.is_empty() {
            return;
        }
        let validated = attributes::validate_attributes(
            self.source,
            attrs,
            target,
            &name.name,
            name.span,
            &mut self.diagnostics,
        );
        if validated.inline {
            self.inline_decls.insert(decl_span);
        }
        if !validated.status.is_empty() {
            // A duplicate declaration keeps the first status, as name resolution keeps the first.
            self.api_status
                .entry(key(&name.name).as_key())
                .or_insert(validated.status);
        }
    }

    /// Validates attributes on a declaration kind that accepts none, reporting each one.
    fn reject_attributes(
        &mut self,
        attrs: &[ast::Attribute],
        target: AttrTarget,
        name: &ast::Ident,
    ) {
        if !attrs.is_empty() {
            attributes::validate_attributes(
                self.source,
                attrs,
                target,
                &name.name,
                name.span,
                &mut self.diagnostics,
            );
        }
    }

    /// Resolves the type an `impl` block implements. Naming it there belongs to declaring the
    /// type's methods, so it is not a use of a deprecated or experimental type.
    fn resolve_impl_target(&mut self, ty: &ast::TypeExpr) -> Ty {
        let uses = self.api_uses.len();
        let resolved = self.resolve_type(ty);
        // Only the implemented type itself; its generic arguments are ordinary uses.
        let ast::TypeKind::Named { path, .. } = &ty.kind else {
            return resolved;
        };
        let target = path.span;
        let mut i = uses;
        while i < self.api_uses.len() {
            let span = self.api_uses[i].span;
            if target.start <= span.start && span.end <= target.end {
                self.api_uses.remove(i);
            } else {
                i += 1;
            }
        }
        resolved
    }

    /// Records a reference at `reference` to the declaration `key` of `module` (`None` for this
    /// module) when it is `@deprecated` or `@experimental` (RFC-0020).
    fn record_api_use(&mut self, reference: ByteSpan, module: Option<&str>, key: &ApiKey) {
        let key = key.as_key();
        let status = match module {
            None => self.api_status.get(&key),
            Some(module) => self
                .registry
                .and_then(|reg| reg.get(module))
                .and_then(|export| export.api_status.get(&key)),
        };
        let Some(status) = status else {
            return;
        };
        for (kind, state) in [
            (ApiUseKind::Deprecated, &status.deprecated),
            (ApiUseKind::Experimental, &status.experimental),
        ] {
            if let Some(state) = state {
                self.api_uses.push(ApiUse {
                    kind,
                    span: reference,
                    state: state.clone(),
                });
            }
        }
    }

    /// Records a call of `method` for the API status checks. A trait impl method has the
    /// status of the trait method it implements; an inherent method has its own.
    fn record_method_api_use(&mut self, reference: ByteSpan, method: &MethodMeta) {
        let name = method.sig.name.clone();
        match &method.trait_name {
            Some(trait_name) => {
                let (module, tr) = match trait_name.rsplit_once('.') {
                    Some((module, tr)) => (Some(module.to_string()), tr),
                    None => (method.module.clone(), trait_name.as_str()),
                };
                let key = ApiKey::TraitMethod {
                    tr: tr.to_string(),
                    name,
                };
                self.record_api_use(reference, module.as_deref(), &key);
            }
            None => {
                let Some(ty) = method.target_type.named_type_name() else {
                    return;
                };
                let ty = ty.rsplit_once('.').map_or(ty, |(_, t)| t).to_string();
                self.record_api_use(
                    reference,
                    method.module.as_deref(),
                    &ApiKey::Method { ty, name },
                );
            }
        }
    }

    fn record_definition(
        &mut self,
        reference: ByteSpan,
        module: Option<&str>,
        declaration: ByteSpan,
    ) {
        if let Some(definitions) = &mut self.definitions {
            definitions.push(crate::Definition {
                reference,
                module: module.map(str::to_owned),
                declaration,
            });
        }
    }

    pub(crate) fn lower_program(&mut self, program: &ast::Program) -> HirProgram {
        self.collect_generic_scopes(program);
        self.collect_attributes(program);
        for item in &program.items {
            let (name, generics) = match item {
                ast::Item::Struct(s) => (&s.name.name, &s.generic_params),
                ast::Item::Enum(e) => (&e.name.name, &e.generic_params),
                _ => continue,
            };
            self.type_arities.insert(name.clone(), generics.len());
        }
        // Pass 0: process `use` imports first so qualified types resolve in Pass 1.
        for item in &program.items {
            if let ast::Item::Use(u) = item {
                if let Some(foreign) = &u.foreign {
                    self.lower_foreign_use(u, foreign);
                    continue;
                }
                let segments: Vec<String> =
                    u.path.segments.iter().map(|s| s.name.clone()).collect();
                let written_path = segments.join(".");
                let full_path = self
                    .registry
                    .map_or(written_path.as_str(), |reg| reg.import_name(&written_path));
                let alias_ident = u
                    .alias
                    .as_ref()
                    .unwrap_or_else(|| u.path.segments.last().expect("path has >=1 segment"));
                let alias = alias_ident.name.clone();

                if let Some((_, prev_span)) = self.import_aliases.get(&alias) {
                    self.emit_duplicate(&alias, alias_ident.span, *prev_span);
                } else {
                    self.import_aliases
                        .insert(alias.clone(), (full_path.to_string(), alias_ident.span));
                }

                // A module path starts with its package's name.
                let package = segments[0].clone();
                if package == "std"
                    && !crate::stdlib::is_module(full_path)
                    && self.registry.and_then(|reg| reg.get(full_path)).is_none()
                {
                    self.emit_error(
                        ErrorCode::E4002,
                        format!("Unknown standard library module '{full_path}'."),
                        u.path.span,
                        format!("cannot import '{written_path}'"),
                    );
                    self.unresolved_imports.insert(alias);
                    continue;
                }
                if let Some(reg) = self.registry {
                    if let Some(reason) = reg.import_error(&written_path) {
                        self.emit_error(
                            ErrorCode::E4002,
                            reason.to_string(),
                            u.path.span,
                            format!("cannot import '{written_path}'"),
                        );
                        self.unresolved_imports.insert(alias.clone());
                    } else if reg.get(full_path).is_some() {
                        // Direct and transitive exports are loaded once below after Pass 0.
                    } else if !full_path.starts_with("std.") && full_path != "std" {
                        let file = segments.join("/");
                        self.emit_error(
                            ErrorCode::E4002,
                            format!(
                                "Undefined module '{full_path}'. A module is the file \
                                 '{file}.avo' under the directory of the file being built, \
                                 or a package: add `{package} = {{ path = \"...\" }}` to \
                                 '[dependencies]' in 'Avocet.toml'."
                            ),
                            u.path.span,
                            format!("module '{full_path}' was not found"),
                        );
                        self.unresolved_imports.insert(alias.clone());
                    }
                } else if !full_path.starts_with("std.") && full_path != "std" {
                    // A single file without sibling modules: no file matched the path.
                    let file = segments.join("/");
                    self.emit_error(
                        ErrorCode::E4002,
                        format!(
                            "Module '{full_path}' cannot be resolved: there is no file \
                             '{file}.avo' under the directory of the file being built. \
                             Create it, or make '{package}' a library package \
                             (`avocet pkg init --lib`, code in 'src/lib.avo') and add \
                             `{package} = {{ path = \"...\" }}` to the '[dependencies]' of \
                             this file's package."
                        ),
                        u.path.span,
                        format!("no module file '{file}.avo'"),
                    );
                    self.unresolved_imports.insert(alias.clone());
                }

                self.imports.push(HirUse {
                    path: full_path.split('.').map(str::to_string).collect(),
                    alias,
                    span: u.span,
                    foreign: None,
                });
            }
        }

        // Load methods and trait impls for directly and transitively imported modules so values
        // whose types originate in transitive dependencies resolve their methods and trait bounds.
        let reachable: Vec<ModuleExport> = self
            .reachable_exports()
            .into_iter()
            .map(|(_, export)| export.clone())
            .collect();
        for export in reachable {
            for imported in export.trait_impls {
                // Neither module sees the other's implementation; this one sees both.
                if let Some(first) = self.trait_impls.iter().find(|i| i.overlaps(&imported)) {
                    let modules = format!("'{}' and '{}'", first.module, imported.module);
                    let direct = |u: &&HirUse| u.path.join(".") == imported.module;
                    let span = self.imports.iter().find(direct).or(self.imports.first());
                    let span = span.map_or_else(ByteSpan::default, |u| u.span);
                    self.emit_error(
                        ErrorCode::E4004,
                        format!(
                            "Modules {modules} both implement '{}' for '{}'.",
                            imported.trait_name, imported.target_type
                        ),
                        span,
                        "a type has one implementation of each trait",
                    );
                }
                self.trait_impls.push(imported);
            }
            for (ty_name, methods) in export.methods_by_type {
                let entry = self.type_methods.entry(ty_name).or_default();
                for m in methods {
                    let function = m.function.map(|name| HirCallee::ImportedFunction {
                        module: export.module_path.clone(),
                        name,
                        param_muts: m.sig.params.iter().map(|p| p.is_mut).collect(),
                    });
                    entry.push(MethodMeta {
                        function,
                        is_pub: m.is_pub,
                        module: Some(export.module_path.clone()),
                        trait_name: m.trait_name,
                        impl_generic_params: m.impl_generic_params,
                        target_type: m.target_type,
                        sig: m.sig,
                    });
                }
            }
        }

        // Pass 1: collect all top-level const, struct, enum, trait, and function signatures.
        for item in &program.items {
            match item {
                ast::Item::Const(c) => {
                    let ty = self.resolve_type(&c.ty);
                    if let Some(prev) = self.const_map.get(&c.name.name) {
                        self.emit_duplicate(&c.name.name, c.name.span, prev.decl_span);
                    } else {
                        self.const_map.insert(
                            c.name.name.clone(),
                            ConstSymbol {
                                ty,
                                decl_span: c.name.span,
                            },
                        );
                    }
                }
                ast::Item::Fn(f) => {
                    let id = FnId(self.fn_sigs.len());
                    let sig = self.build_fn_sig(id, f);
                    if let Some(&prev_id) = self.fn_map.get(&sig.name) {
                        let prev_span = self.fn_sigs[prev_id.0].span;
                        self.emit_duplicate(&sig.name, sig.span, prev_span);
                    } else {
                        self.fn_map.insert(sig.name.clone(), id);
                    }
                    self.fn_sigs.push(sig);
                }
                // Metadata-only native API signatures are valid declarations. They do not
                // produce executable Avocet bodies; executable FFI remains `use c` / `use py`.
                ast::Item::ExternFn(_) => {}
                ast::Item::Struct(s) => {
                    let id = StructId(self.structs.len());
                    let mut fields = Vec::with_capacity(s.fields.len());
                    let mut seen_fields: HashMap<String, ByteSpan> = HashMap::new();
                    for f in &s.fields {
                        if let Some(&prev_span) = seen_fields.get(&f.name.name) {
                            self.emit_duplicate(&f.name.name, f.name.span, prev_span);
                        } else {
                            seen_fields.insert(f.name.name.clone(), f.name.span);
                        }
                        if let Some(default) = &f.default {
                            self.field_defaults.insert(
                                (s.name.name.clone(), f.name.name.clone()),
                                default.clone(),
                            );
                        }
                        fields.push(StructFieldMeta {
                            is_pub: f.is_pub,
                            name: f.name.name.clone(),
                            ty: self.resolve_type(&f.ty),
                            has_default: f.default.is_some(),
                            span: f.name.span,
                        });
                    }
                    if let Some(&prev_id) = self.struct_map.get(&s.name.name) {
                        let prev_span = self.structs[prev_id.0].span;
                        self.emit_duplicate(&s.name.name, s.name.span, prev_span);
                    } else {
                        self.struct_map.insert(s.name.name.clone(), id);
                    }
                    self.structs.push(StructMeta {
                        id,
                        name: s.name.name.clone(),
                        generic_params: s.generic_params.iter().map(|g| g.name.clone()).collect(),
                        fields,
                        span: s.name.span,
                    });
                }
                ast::Item::Enum(e) => {
                    let id = EnumId(self.enums.len());
                    let mut variants = Vec::with_capacity(e.variants.len());
                    let mut seen_variants: HashMap<String, ByteSpan> = HashMap::new();
                    for v in &e.variants {
                        if let Some(&prev_span) = seen_variants.get(&v.name.name) {
                            self.emit_duplicate(&v.name.name, v.name.span, prev_span);
                        } else {
                            seen_variants.insert(v.name.name.clone(), v.name.span);
                        }
                        let kind = match &v.kind {
                            ast::EnumVariantKind::Unit => EnumVariantMetaKind::Unit,
                            ast::EnumVariantKind::Tuple(tys) => EnumVariantMetaKind::Tuple(
                                tys.iter().map(|t| self.resolve_type(t)).collect(),
                            ),
                            ast::EnumVariantKind::Struct(sfields) => {
                                let mut metas = Vec::with_capacity(sfields.len());
                                let mut seen_sf: HashMap<String, ByteSpan> = HashMap::new();
                                for f in sfields {
                                    if let Some(&prev_span) = seen_sf.get(&f.name.name) {
                                        self.emit_duplicate(&f.name.name, f.name.span, prev_span);
                                    } else {
                                        seen_sf.insert(f.name.name.clone(), f.name.span);
                                    }
                                    if let Some(default) = &f.default {
                                        self.field_defaults.insert(
                                            (
                                                format!("{}.{}", e.name.name, v.name.name),
                                                f.name.name.clone(),
                                            ),
                                            default.clone(),
                                        );
                                    }
                                    metas.push(StructFieldMeta {
                                        is_pub: true,
                                        name: f.name.name.clone(),
                                        ty: self.resolve_type(&f.ty),
                                        has_default: f.default.is_some(),
                                        span: f.name.span,
                                    });
                                }
                                EnumVariantMetaKind::Struct(metas)
                            }
                        };
                        variants.push(EnumVariantMeta {
                            name: v.name.name.clone(),
                            kind,
                            span: v.name.span,
                        });
                    }
                    if let Some(&prev_id) = self.enum_map.get(&e.name.name) {
                        let prev_span = self.enums[prev_id.0].span;
                        self.emit_duplicate(&e.name.name, e.name.span, prev_span);
                    } else {
                        self.enum_map.insert(e.name.name.clone(), id);
                    }
                    self.enums.push(EnumMeta {
                        id,
                        name: e.name.name.clone(),
                        generic_params: e.generic_params.iter().map(|g| g.name.clone()).collect(),
                        variants,
                        span: e.name.span,
                    });
                }
                ast::Item::Trait(t) => {
                    let id = TraitId(self.traits.len());
                    self.current_self_ty = Some(Ty::Named {
                        name: "Self".to_string(),
                        args: Vec::new(),
                    });
                    let mut methods = Vec::with_capacity(t.methods.len());
                    let mut seen_methods: HashMap<String, ByteSpan> = HashMap::new();
                    for (m_idx, m) in t.methods.iter().enumerate() {
                        if let Some(&prev_span) = seen_methods.get(&m.name.name) {
                            self.emit_duplicate(&m.name.name, m.name.span, prev_span);
                        } else {
                            seen_methods.insert(m.name.name.clone(), m.name.span);
                        }
                        methods.push(self.build_trait_method_sig(FnId(m_idx), m));
                    }
                    self.current_self_ty = None;
                    if let Some(&prev_id) = self.trait_map.get(&t.name.name) {
                        let prev_span = self.traits[prev_id.0].span;
                        self.emit_duplicate(&t.name.name, t.name.span, prev_span);
                    } else {
                        self.trait_map.insert(t.name.name.clone(), id);
                    }
                    self.traits.push(TraitMeta {
                        id,
                        is_pub: t.is_pub,
                        name: t.name.name.clone(),
                        generic_params: t.generic_params.iter().map(|g| g.name.clone()).collect(),
                        methods,
                        contracts: Vec::new(),
                        span: t.name.span,
                    });
                }
                ast::Item::Impl(_) | ast::Item::Use(_) | ast::Item::Test(_) => {}
            }
        }

        self.collect_type_bounds(program);

        // Pass 1b: collect impl method signatures and trait impl relationships.
        let mut impl_blocks: Vec<ImplBlock> = Vec::new();
        for item in &program.items {
            if let ast::Item::Impl(imp) = item {
                let target_type = self.resolve_impl_target(&imp.target_type);
                self.current_self_ty = Some(target_type.clone());
                let impl_generics: Vec<String> =
                    imp.generic_params.iter().map(|g| g.name.clone()).collect();
                let mut functions = Vec::new();
                if self.check_impl_target(imp, &target_type, &impl_generics) {
                    let type_name = target_type.method_owner();
                    let bounds = self.impl_bounds(imp);
                    // D1: `a.f(x)` names either a method or a function value field of `a`,
                    // never both. A trait implementation also brings the trait's methods.
                    let mut method_names: Vec<(String, ByteSpan)> = imp
                        .methods
                        .iter()
                        .map(|m| (m.name.name.clone(), m.name.span))
                        .collect();
                    let impl_trait = imp
                        .trait_path
                        .as_ref()
                        .map(|tpath| self.canonicalize_trait_path_name(tpath));
                    if let (Some(tpath), Some(canonical_trait)) =
                        (&imp.trait_path, impl_trait.clone())
                    {
                        for tm in self
                            .lookup_trait_methods(&canonical_trait)
                            .unwrap_or_default()
                        {
                            if !method_names.iter().any(|(n, _)| *n == tm.name) {
                                method_names.push((tm.name.clone(), tpath.span));
                            }
                        }
                        let own = ExportedTraitImpl {
                            module: String::new(),
                            trait_name: canonical_trait,
                            target_type: target_type.clone(),
                            generic_params: impl_generics.clone(),
                            generic_bounds: bounds.clone(),
                        };
                        // `check_duplicate_impl` compares the blocks of this module.
                        let imported = |i: &&ExportedTraitImpl| !i.module.is_empty();
                        let mut imported = self.trait_impls.iter().filter(imported);
                        if let Some(first) = imported.find(|i| i.overlaps(&own)) {
                            let module = first.module.clone();
                            self.emit_error(
                                ErrorCode::E4004,
                                format!(
                                    "Module '{module}' already implements '{}' for '{target_type}'.",
                                    own.trait_name
                                ),
                                tpath.span,
                                "a type has one implementation of each trait",
                            );
                        }
                        self.trait_impls.push(own);
                    }
                    self.check_field_method_clash(&type_name, &method_names);
                    let block = ImplBlock {
                        target: target_type.erase_params(&impl_generics),
                        trait_impl: imp
                            .trait_path
                            .as_ref()
                            .zip(impl_trait.clone())
                            .map(|(tpath, name)| (name, tpath.span)),
                        methods: imp.methods.iter().map(|m| m.name.clone()).collect(),
                    };
                    self.check_duplicate_impl(&impl_blocks, &block);
                    impl_blocks.push(block);
                    let as_functions = self.implements_by_type(
                        &target_type,
                        &impl_generics,
                        imp.trait_path.is_some(),
                    );
                    for (idx, m) in imp.methods.iter().enumerate() {
                        let mut sig = self.build_fn_sig(FnId(idx), m);
                        sig.generic_bounds.extend(bounds.iter().cloned());
                        let has_self = sig.params.first().is_some_and(|p| p.is_self);
                        if !has_self {
                            self.check_variant_clash(&type_name, &m.name);
                        }
                        let function = (as_functions || !has_self).then(|| {
                            let id = FnId(self.fn_sigs.len());
                            self.fn_sigs.push(impl_fn_sig(
                                id,
                                &sig,
                                impl_trait.as_deref(),
                                &target_type,
                                &impl_generics,
                            ));
                            id
                        });
                        functions.push(function);
                        let function = function.map(HirCallee::Function);
                        let is_pub = imp.trait_path.is_some() || sig.is_pub;
                        self.type_methods
                            .entry(type_name.clone())
                            .or_default()
                            .push(MethodMeta {
                                is_pub,
                                module: None,
                                trait_name: impl_trait.clone(),
                                impl_generic_params: impl_generics.clone(),
                                target_type: target_type.clone(),
                                sig,
                                function,
                            });
                    }
                }
                self.impl_functions.push(functions);
                self.current_self_ty = None;
            }
        }

        self.check_public_signatures(program);

        // Check globals before any body can refer to them. A constant can read one that is
        // declared later, so their values are computed in dependency order, and the later
        // stages receive them in that order.
        let mut consts = Vec::new();
        let mut const_names = Vec::new();
        for item in &program.items {
            let ast::Item::Const(c) = item else {
                continue;
            };
            let expected_ty = self.resolve_type(&c.ty);
            let mut ctx = BodyChecker::new(self, Ty::Unit);
            let mut value = ctx.check_expr(&c.value, Some(&expected_ty));
            ctx.expect_assignable(&expected_ty, &value.ty, value.span, "constant value");
            coerce_optional(&mut value, &expected_ty);
            ctx.validate_const_expr(&value);
            const_names.push(c.name.span);
            consts.push(HirConst {
                is_pub: c.is_pub,
                name: c.name.name.clone(),
                ty: expected_ty,
                value,
                span: c.span,
            });
        }

        let order = const_order(&consts);
        for &at in &order.sorted {
            BodyChecker::new(self, Ty::Unit).evaluate_const(const_names[at], &consts[at].value);
        }
        self.report_const_cycles(&order.cycles, &consts, &const_names);
        let consts: Vec<HirConst> = order
            .sorted
            .iter()
            .chain(&order.unresolved)
            .map(|&at| consts[at].clone())
            .collect();

        // Implementations inherit these, so they come before every body.
        let mut conditions = self.lower_trait_contracts(program);

        // Pass 2: type-check structs/invariants, enums, traits, impls, functions, and tests.
        let mut structs = Vec::new();
        let mut enums = Vec::new();
        let mut traits = Vec::new();
        let mut impls = Vec::new();
        let mut functions = Vec::new();
        let mut tests = Vec::new();
        let mut fn_idx = 0usize;
        let mut struct_idx = 0usize;
        let mut enum_idx = 0usize;
        let mut trait_idx = 0usize;

        for item in &program.items {
            match item {
                ast::Item::Struct(s) => {
                    let id = self.structs[struct_idx].id;
                    struct_idx += 1;
                    structs.push(self.lower_struct(s, id, &mut conditions));
                }
                ast::Item::Enum(e) => {
                    let id = self.enums[enum_idx].id;
                    enum_idx += 1;
                    enums.push(self.lower_enum(e, id));
                }
                ast::Item::Trait(t) => {
                    let tmeta = self.traits[trait_idx].clone();
                    trait_idx += 1;
                    traits.push(HirTrait {
                        id: tmeta.id,
                        is_pub: tmeta.is_pub,
                        name: tmeta.name,
                        generic_params: tmeta.generic_params,
                        methods: tmeta.methods,
                        contracts: tmeta.contracts,
                        span: t.span,
                    });
                }
                ast::Item::Impl(imp) => {
                    let mut lowered = self.lower_impl(imp);
                    lowered.functions = std::mem::take(&mut self.impl_functions[impls.len()]);
                    for (id, m) in lowered.functions.iter().zip(&lowered.methods) {
                        if let Some(id) = id {
                            self.fn_sigs[id.0]
                                .contract_texts
                                .clone_from(&m.sig.contract_texts);
                        }
                    }
                    impls.push(lowered);
                }
                ast::Item::Fn(f) => {
                    let sig = self.fn_sigs[fn_idx].clone();
                    fn_idx += 1;
                    let hir_fn = self.lower_fn(f, sig);
                    functions.push(hir_fn);
                }
                ast::Item::Test(t) => {
                    let hir_test = self.lower_test(t);
                    tests.push(hir_test);
                }
                ast::Item::Const(_) | ast::Item::Use(_) => {}
                ast::Item::ExternFn(_) => {}
            }
        }

        self.attach_foreign_functions();
        let (mut imported_structs, imported_enums) = self.imported_types();
        imported_structs.extend(self.c_structs.values().cloned());
        if self.uses_json {
            imported_structs.push(std_json::error_struct());
        }
        if self.uses_io_error {
            imported_structs.push(std_sys::io_error_struct());
        }
        if self.uses_url {
            imported_structs.push(std_sys::url_struct());
        }
        if self.uses_process_output {
            imported_structs.push(std_sys::process_output_struct());
        }
        for imp in &impls {
            for (id, m) in imp.functions.iter().zip(&imp.methods) {
                let Some(id) = id else {
                    continue;
                };
                let mut f = m.clone();
                f.sig = self.fn_sigs[id.0].clone();
                functions.push(f);
            }
        }
        functions.extend(conditions.functions);
        functions.extend(self.default_thunks(program, &impls, &structs, &enums));
        self.check_contract_calls(&mut functions, &mut impls, &conditions.owners);
        self.check_type_bounds(program);
        // A default is checked at its declaration and again wherever it fills an omitted
        // argument or field; report each problem in it once.
        let mut reported = HashSet::new();
        self.diagnostics.retain(|d| {
            reported.insert((d.code.clone(), d.message.clone(), format!("{:?}", d.spans)))
        });
        let api_uses = std::mem::take(&mut self.api_uses);
        self.diagnostics
            .extend(attributes::api_use_diagnostics(self.source, api_uses));
        HirProgram {
            impl_fns: self.impl_fns(),
            imported_consts: self.imported_consts(),
            type_bounds: std::mem::take(&mut self.type_bounds),
            api_status: self.api_status.clone(),
            imports: self.imports.clone(),
            consts,
            structs,
            enums,
            traits,
            impls,
            functions,
            tests,
            imported_structs,
            imported_enums,
            value_eq_plans: std::mem::take(&mut self.value_eq_plans),
            value_eq_requirements: std::mem::take(&mut self.value_eq_requirements),
        }
    }

    /// The trait methods that functions implement, in a deterministic order.
    fn impl_fns(&self) -> Vec<ImplFn> {
        let mut out: Vec<ImplFn> = self
            .type_methods
            .values()
            .flatten()
            .filter(|m| m.has_self())
            .filter_map(|m| {
                let (module, function) = match m.function.as_ref()? {
                    HirCallee::Function(id) => (None, self.fn_sigs[id.0].name.clone()),
                    HirCallee::ImportedFunction { module, name, .. } => {
                        (Some(module.clone()), name.clone())
                    }
                    _ => return None,
                };
                Some(ImplFn {
                    trait_name: m.trait_name.clone()?,
                    method: m.sig.name.clone(),
                    generic_params: m.impl_generic_params.clone(),
                    target_type: m.target_type.clone(),
                    module,
                    function,
                })
            })
            .collect();
        out.sort_by(|a, b| (&a.module, &a.function).cmp(&(&b.module, &b.function)));
        out
    }

    /// Whether the type parameters of `target` are those of its declaration in this module, so
    /// its name is enough to find a method.
    fn implements_by_type(&self, target: &Ty, generics: &[String], is_trait: bool) -> bool {
        let Ty::Named { name, args } = target else {
            return true;
        };
        if !self.struct_map.contains_key(name) && !self.enum_map.contains_key(name) {
            return is_trait;
        }
        let mut open = HashSet::new();
        !args.iter().all(|arg| match arg {
            Ty::Named { name, args } => {
                args.is_empty() && generics.contains(name) && open.insert(name)
            }
            _ => false,
        })
    }

    /// Reports an `impl` block whose target cannot have it: any type at all, or a built-in type
    /// without a trait.
    fn check_impl_target(&mut self, imp: &ast::ImplDecl, target: &Ty, generics: &[String]) -> bool {
        let own =
            |name: &String| self.struct_map.contains_key(name) || self.enum_map.contains_key(name);
        let (message, label) = match target {
            Ty::Error => return false,
            Ty::Named { name, .. } if generics.contains(name) => (
                format!("An implementation cannot target every type '{name}'."),
                "name a type such as a struct, 'i64' or '[T]'",
            ),
            Ty::Named { name, .. } if own(name) || !is_std_type(name) => return true,
            _ if imp.trait_path.is_some() => return true,
            _ => (
                format!("Methods of the built-in type '{target}' need a trait."),
                "declare a trait with these methods and implement it for the type",
            ),
        };
        self.emit_error(ErrorCode::E4001, message, imp.target_type.span, label);
        false
    }

    /// Exports of modules directly or transitively imported by this module, following
    /// `ModuleExport::imports`, in deterministic breadth-first order without duplicates.
    fn reachable_exports(&self) -> Vec<(&str, &ModuleExport)> {
        let Some(reg) = self.registry else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        for import in self
            .imports
            .iter()
            .filter(|u| u.foreign.is_none() && !self.unresolved_imports.contains(&u.alias))
        {
            let module = import.path.join(".");
            if seen.insert(module.clone()) {
                queue.push_back(module);
            }
        }
        while let Some(module) = queue.pop_front() {
            let Some(export) = reg.get(&module) else {
                continue;
            };
            for dep in &export.imports {
                if seen.insert(dep.clone()) {
                    queue.push_back(dep.clone());
                }
            }
            out.push((export.module_path.as_str(), export));
        }
        out
    }

    /// The structs and enums of modules this program directly or transitively imports, under
    /// their qualified names (`module.Type`); the registry already qualified their field types.
    fn imported_types(&self) -> (Vec<HirStruct>, Vec<HirEnum>) {
        let mut structs = Vec::new();
        let mut enums = Vec::new();
        for (module, export) in self.reachable_exports() {
            let mut names: Vec<&String> = export.structs.keys().collect();
            names.sort();
            for name in names {
                let mut s = export.structs[name].1.clone();
                s.name = format!("{module}.{name}");
                structs.push(s);
            }
            let mut names: Vec<&String> = export.enums.keys().collect();
            names.sort();
            for name in names {
                let mut e = export.enums[name].1.clone();
                e.name = format!("{module}.{name}");
                enums.push(e);
            }
        }
        (structs, enums)
    }

    /// A cycle of constants gives none of them a value.
    fn report_const_cycles(
        &mut self,
        cycles: &[Vec<usize>],
        consts: &[HirConst],
        names: &[ByteSpan],
    ) {
        for cycle in cycles {
            let first = &consts[cycle[0]].name;
            let path: Vec<&str> = cycle
                .iter()
                .chain(&cycle[..1])
                .map(|&at| consts[at].name.as_str())
                .collect();
            self.emit_error(
                ErrorCode::E4007,
                format!(
                    "The value of constant '{first}' depends on itself: {}.",
                    path.join(" -> ")
                ),
                names[cycle[0]],
                "a constant cannot read itself",
            );
        }
    }

    /// The public constants of the modules this program imports, under the names
    /// `HirExprKind::ConstRef` spells them by, with the values their modules evaluated.
    fn imported_consts(&self) -> Vec<HirConst> {
        let Some(reg) = self.registry else {
            return Vec::new();
        };
        let modules: BTreeSet<String> = self
            .imports
            .iter()
            .filter(|u| u.foreign.is_none())
            .map(|u| u.path.join("."))
            .collect();
        let mut consts = Vec::new();
        for module in modules {
            let Some(export) = reg.get(&module) else {
                continue;
            };
            let mut exported: Vec<&HirConst> = export
                .consts
                .values()
                .filter(|c| c.is_pub && !matches!(c.value.kind, HirExprKind::Error))
                .collect();
            exported.sort_by(|a, b| a.name.cmp(&b.name));
            consts.extend(exported.into_iter().map(|c| HirConst {
                name: format!("{module}.{}", c.name),
                span: ByteSpan::default(),
                ..c.clone()
            }));
        }
        consts
    }

    /// The value of the constant a `ConstRef` names: one of this module, found by its
    /// declaration, or one an imported module exports (`module.NAME`).
    fn const_value(&self, name: &str, decl_span: ByteSpan) -> Option<ConstVal> {
        // The declaration span of an imported constant is a position in another file.
        let Some((module, name)) = name.rsplit_once('.') else {
            return self.const_values.get(&decl_span).cloned();
        };
        let exported = self.registry?.get(module)?.consts.get(name)?;
        eval_const_expr(&exported.value, &|_, _| None).ok()
    }

    fn build_fn_sig(&mut self, id: FnId, f: &ast::FnDecl) -> FnSig {
        let mut params = Vec::with_capacity(f.params.len());
        let mut seen_params: HashMap<String, ByteSpan> = HashMap::new();
        for (idx, p) in f.params.iter().enumerate() {
            if let Some(&prev_span) = seen_params.get(&p.name.name) {
                self.emit_duplicate(&p.name.name, p.name.span, prev_span);
            } else {
                seen_params.insert(p.name.name.clone(), p.name.span);
            }
            let ty = self.resolve_type(&p.ty);
            let insert_mut_at = if p.is_self {
                p.name.span.start
            } else {
                p.ty.span.start
            };
            if let Some(default) = &p.default {
                self.param_defaults
                    .insert((f.name.name.clone(), p.span), default.clone());
            }
            params.push(HirParam {
                local_id: LocalId(idx),
                name: p.name.name.clone(),
                is_mut: p.is_mut,
                is_self: p.is_self,
                ty,
                has_default: p.default.is_some(),
                span: p.span,
                insert_mut_at,
            });
        }
        let return_type = f
            .return_type
            .as_ref()
            .map_or(Ty::Unit, |t| self.resolve_type(t));
        let contract_texts = f.contracts.iter().map(|c| c.raw_text.clone()).collect();
        let generic_bounds = self.collect_generic_bounds(&f.generic_bounds);
        FnSig {
            inline_hint: self.inline_decls.contains(&f.span),
            contract_blocker: None,
            id,
            is_pub: f.is_pub,
            is_async: f.is_async,
            name: f.name.name.clone(),
            generic_params: f.generic_params.iter().map(|g| g.name.clone()).collect(),
            generic_bounds,
            params,
            return_type,
            contract_texts,
            span: f.name.span,
        }
    }

    fn canonicalize_trait_path_name(&self, path: &ast::Path) -> String {
        if path.segments.len() == 2
            && let Some((mod_path, _)) = self.import_aliases.get(&path.segments[0].name)
        {
            return format!("{mod_path}.{}", path.segments[1].name);
        }
        path.segments
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>()
            .join(".")
    }

    fn collect_generic_bounds(&self, bounds: &[ast::GenericBound]) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for b in bounds {
            for tpath in &b.traits {
                out.push((
                    b.param.name.clone(),
                    self.canonicalize_trait_path_name(tpath),
                ));
            }
        }
        out
    }

    /// The bounds that the type parameters of `imp` satisfy in each of its methods. They are part
    /// of the method signatures, so a call checks them against the receiver's type arguments.
    ///
    /// In `impl<T> Ranked<T>`, `T` also satisfies the bounds that `Ranked` declares.
    fn impl_bounds(&self, imp: &ast::ImplDecl) -> Vec<(String, String)> {
        let mut bounds = self.collect_generic_bounds(&imp.generic_bounds);
        if let ast::TypeKind::Named { path, generic_args } = &imp.target_type.kind {
            let name = self.canonicalize_trait_path_name(path);
            for bound in self.declared_type_bounds(&name) {
                if let Some(ast::TypeKind::Named { path, .. }) =
                    generic_args.get(bound.index).map(|arg| &arg.kind)
                    && let [param] = path.segments.as_slice()
                    && imp.generic_params.iter().any(|p| p.name == param.name)
                {
                    let implied = (param.name.clone(), bound.trait_name);
                    if !bounds.contains(&implied) {
                        bounds.push(implied);
                    }
                }
            }
        }
        bounds
    }

    fn collect_type_bounds(&mut self, program: &ast::Program) {
        for item in &program.items {
            let (name, params, declared) = match item {
                ast::Item::Struct(s) => (&s.name, &s.generic_params, &s.generic_bounds),
                ast::Item::Enum(e) => (&e.name, &e.generic_params, &e.generic_bounds),
                _ => continue,
            };
            self.check_bound_traits(declared);
            let bounds: Vec<TypeBound> = self
                .collect_generic_bounds(declared)
                .into_iter()
                .filter_map(|(param, trait_name)| {
                    let index = params.iter().position(|p| p.name == param)?;
                    Some(TypeBound {
                        index,
                        param,
                        trait_name,
                    })
                })
                .collect();
            if !bounds.is_empty() {
                self.type_bounds.entry(name.name.clone()).or_insert(bounds);
            }
        }
    }

    /// The bounds that the declaration of `type_name` puts on its type parameters. A bound of
    /// another module names its trait as this module does (`lib.Named`).
    fn declared_type_bounds(&self, type_name: &str) -> Vec<TypeBound> {
        if let Some(bounds) = self.type_bounds.get(type_name) {
            return bounds.clone();
        }
        let Some((module, local)) = type_name.rsplit_once('.') else {
            return Vec::new();
        };
        let Some(export) = self.registry.and_then(|registry| registry.get(module)) else {
            return Vec::new();
        };
        let mut bounds = export.type_bounds.get(local).cloned().unwrap_or_default();
        for bound in &mut bounds {
            if export.traits.contains_key(&bound.trait_name) {
                bound.trait_name = format!("{module}.{}", bound.trait_name);
            }
        }
        bounds
    }

    /// The bounds of the type parameters in scope at `span`.
    fn bounds_in_scope(&self, program: &ast::Program, span: ByteSpan) -> Vec<(String, String)> {
        let within = |scope: ByteSpan| scope.start <= span.start && span.end <= scope.end;
        let of_methods = |methods: &mut dyn Iterator<Item = (ByteSpan, &[ast::GenericBound])>| {
            methods
                .filter(|(scope, _)| within(*scope))
                .flat_map(|(_, bounds)| self.collect_generic_bounds(bounds))
                .collect::<Vec<_>>()
        };
        let mut found = Vec::new();
        for item in &program.items {
            match item {
                ast::Item::Fn(f) if within(f.span) => {
                    found.extend(self.collect_generic_bounds(&f.generic_bounds));
                }
                ast::Item::Struct(s) if within(s.span) => {
                    found.extend(self.collect_generic_bounds(&s.generic_bounds));
                }
                ast::Item::Enum(e) if within(e.span) => {
                    found.extend(self.collect_generic_bounds(&e.generic_bounds));
                }
                ast::Item::Impl(imp) if within(imp.span) => {
                    found.extend(self.impl_bounds(imp));
                    found.extend(of_methods(
                        &mut imp.methods.iter().map(|m| (m.span, &m.generic_bounds[..])),
                    ));
                }
                ast::Item::Trait(t) if within(t.span) => {
                    found.extend(of_methods(
                        &mut t.methods.iter().map(|m| (m.span, &m.generic_bounds[..])),
                    ));
                }
                _ => {}
            }
        }
        found
    }

    /// `E4014` for each generic type whose arguments do not satisfy the bounds of its
    /// declaration. A value is reported only when its type is not already reported where it is
    /// written.
    fn check_type_bounds(&mut self, program: &ast::Program) {
        let mut uses = std::mem::take(&mut self.type_uses);
        uses.sort_by_key(|type_use| type_use.is_value);
        let mut checked = HashSet::new();
        let mut written = HashSet::new();
        for TypeUse { ty, span, is_value } in uses {
            let Ty::Named { name, args } = &ty else {
                continue;
            };
            let bounds = self.declared_type_bounds(name);
            let text = ty.to_string();
            if bounds.is_empty()
                || is_value && written.contains(&text)
                || !checked.insert((span.start, span.end, text.clone()))
            {
                continue;
            }
            let active = self.bounds_in_scope(program, span);
            for bound in bounds {
                let Some(arg) = args.get(bound.index).filter(|arg| !arg.contains_error()) else {
                    continue;
                };
                let mut checker = BodyChecker::new(self, Ty::Unit);
                checker.active_generic_bounds.clone_from(&active);
                if checker.satisfies_bound(arg, &bound.trait_name) {
                    continue;
                }
                if !is_value {
                    written.insert(text.clone());
                }
                self.emit_error(
                    ErrorCode::E4014,
                    format!(
                        "Type '{arg}' does not implement trait '{}' required by type parameter '{}' of '{name}'.",
                        bound.trait_name, bound.param
                    ),
                    span,
                    format!("'{arg}' does not implement '{}'", bound.trait_name),
                );
            }
        }
    }

    fn lookup_trait_methods(&self, canonical_trait_name: &str) -> Option<Vec<FnSig>> {
        if let Some(&tid) = self.trait_map.get(canonical_trait_name) {
            return Some(self.traits[tid.0].methods.clone());
        }
        if let Some(reg) = self.registry
            && let Some((mod_path, tname)) = canonical_trait_name.rsplit_once('.')
            && let Some(export) = reg.get(mod_path)
            && let Some((_, ht)) = export.traits.get(tname)
        {
            return Some(ht.methods.clone());
        }
        None
    }

    fn lookup_enum_shape(&self, canonical_enum_name: &str) -> Option<EnumShape> {
        if let Some(&eid) = self.enum_map.get(canonical_enum_name) {
            let emeta = &self.enums[eid.0];
            let variants = emeta
                .variants
                .iter()
                .map(|v| {
                    let shape = match &v.kind {
                        EnumVariantMetaKind::Unit => VariantPatternShape::Unit,
                        EnumVariantMetaKind::Tuple(tys) => VariantPatternShape::Tuple(tys.clone()),
                        EnumVariantMetaKind::Struct(fields) => VariantPatternShape::Struct(
                            fields
                                .iter()
                                .map(|f| (f.name.clone(), f.ty.clone()))
                                .collect(),
                        ),
                    };
                    (v.name.clone(), shape)
                })
                .collect();
            return Some(EnumShape {
                display_name: emeta.name.clone(),
                generic_params: emeta.generic_params.clone(),
                variants,
            });
        }
        if let Some(reg) = self.registry
            && let Some((mod_path, ename)) = canonical_enum_name.rsplit_once('.')
            && let Some(export) = reg.get(mod_path)
            && let Some((_, he)) = export.enums.get(ename)
        {
            let display_prefix = self
                .import_aliases
                .iter()
                .find(|(_, (mp, _))| mp == mod_path)
                .map(|(alias, _)| format!("{alias}.{}", he.name))
                .unwrap_or_else(|| format!("{mod_path}.{}", he.name));
            let variants = he
                .variants
                .iter()
                .map(|v| {
                    let shape = match &v.kind {
                        HirEnumVariantKind::Unit => VariantPatternShape::Unit,
                        HirEnumVariantKind::Tuple(tys) => VariantPatternShape::Tuple(tys.clone()),
                        HirEnumVariantKind::Struct(fields) => VariantPatternShape::Struct(
                            fields
                                .iter()
                                .map(|f| (f.name.clone(), f.ty.clone()))
                                .collect(),
                        ),
                    };
                    (v.name.clone(), shape)
                })
                .collect();
            return Some(EnumShape {
                display_name: display_prefix,
                generic_params: he.generic_params.clone(),
                variants,
            });
        }
        None
    }

    fn build_trait_method_sig(&mut self, id: FnId, m: &ast::FnSignature) -> FnSig {
        let mut params = Vec::with_capacity(m.params.len());
        let mut seen_params: HashMap<String, ByteSpan> = HashMap::new();
        for (idx, p) in m.params.iter().enumerate() {
            if let Some(&prev_span) = seen_params.get(&p.name.name) {
                self.emit_duplicate(&p.name.name, p.name.span, prev_span);
            } else {
                seen_params.insert(p.name.name.clone(), p.name.span);
            }
            let ty = self.resolve_type(&p.ty);
            let insert_mut_at = if p.is_self {
                p.name.span.start
            } else {
                p.ty.span.start
            };
            if let Some(default) = &p.default {
                self.param_defaults
                    .insert((m.name.name.clone(), p.span), default.clone());
            }
            params.push(HirParam {
                local_id: LocalId(idx),
                name: p.name.name.clone(),
                is_mut: p.is_mut,
                is_self: p.is_self,
                ty,
                has_default: p.default.is_some(),
                span: p.span,
                insert_mut_at,
            });
        }
        let return_type = m
            .return_type
            .as_ref()
            .map_or(Ty::Unit, |t| self.resolve_type(t));
        let contract_texts = m.contracts.iter().map(|c| c.raw_text.clone()).collect();
        let generic_bounds = self.collect_generic_bounds(&m.generic_bounds);
        FnSig {
            inline_hint: false,
            contract_blocker: None,
            id,
            is_pub: true,
            is_async: m.is_async,
            name: m.name.name.clone(),
            generic_params: m.generic_params.iter().map(|g| g.name.clone()).collect(),
            generic_bounds,
            params,
            return_type,
            contract_texts,
            span: m.name.span,
        }
    }

    /// Validates that every trait in `bounds` exists and is visible. A bound has no place for
    /// type arguments, so it cannot name a generic trait.
    fn check_bound_traits(&mut self, bounds: &[ast::GenericBound]) {
        for tpath in bounds.iter().flat_map(|bound| &bound.traits) {
            let Some(found) = self.resolve_trait_path(tpath) else {
                continue;
            };
            if !found.generic_params.is_empty() {
                self.emit_error(
                    ErrorCode::E4003,
                    format!(
                        "Trait '{}' takes {} type argument(s), so it cannot be a bound.",
                        found.name,
                        found.generic_params.len()
                    ),
                    tpath.span,
                    "a bound names a trait without type parameters",
                );
            }
        }
    }

    fn resolve_trait_path(&mut self, path: &ast::Path) -> Option<ResolvedTrait> {
        let name = self.canonicalize_trait_path_name(path);
        if std_json::is_trait(&name) {
            return Some(ResolvedTrait {
                id: None,
                name,
                generic_params: Vec::new(),
                methods: Vec::new(),
                module: None,
                contracts: Vec::new(),
            });
        }
        match path.segments.as_slice() {
            [single] => {
                if let Some(&tid) = self.trait_map.get(&single.name) {
                    let tmeta = &self.traits[tid.0];
                    let result = ResolvedTrait {
                        id: Some(tid),
                        name: tmeta.name.clone(),
                        generic_params: tmeta.generic_params.clone(),
                        methods: tmeta.methods.clone(),
                        module: None,
                        contracts: tmeta.contracts.clone(),
                    };
                    self.record_definition(single.span, None, tmeta.span);
                    self.record_api_use(single.span, None, &ApiKey::Trait(single.name.clone()));
                    Some(result)
                } else {
                    self.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined trait '{}'.", single.name),
                        single.span,
                        format!("trait '{}' is not defined in this scope", single.name),
                    );
                    None
                }
            }
            [mod_seg, trait_seg] => {
                let Some((mod_path, _)) = self.import_aliases.get(&mod_seg.name).cloned() else {
                    self.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined module alias '{}'.", mod_seg.name),
                        mod_seg.span,
                        format!("module '{}' is not imported", mod_seg.name),
                    );
                    return None;
                };
                let Some(export) = self.registry.and_then(|r| r.get(&mod_path)) else {
                    self.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined trait '{}.{}'.", mod_seg.name, trait_seg.name),
                        path.span,
                        "trait could not be resolved",
                    );
                    return None;
                };
                self.record_definition(mod_seg.span, Some(&mod_path), ByteSpan::default());
                match export.traits.get(&trait_seg.name) {
                    Some((is_pub, t)) => {
                        if !*is_pub {
                            self.emit_error(
                                ErrorCode::E4011,
                                format!(
                                    "Trait '{}' from module '{}' is private; mark it 'pub trait' to implement it here.",
                                    trait_seg.name, mod_path
                                ),
                                trait_seg.span,
                                "private trait cannot be accessed outside its module",
                            );
                        } else {
                            self.record_definition(trait_seg.span, Some(&mod_path), t.span);
                            self.record_api_use(
                                path.span,
                                Some(&mod_path),
                                &ApiKey::Trait(trait_seg.name.clone()),
                            );
                        }
                        Some(ResolvedTrait {
                            id: None,
                            name: format!("{mod_path}.{}", t.name),
                            generic_params: t.generic_params.clone(),
                            methods: t.methods.clone(),
                            contracts: t.contracts.clone(),
                            module: Some(mod_path),
                        })
                    }
                    None => {
                        self.emit_error(
                            ErrorCode::E4002,
                            format!(
                                "Undefined trait '{}' in module '{}'.",
                                trait_seg.name, mod_path
                            ),
                            trait_seg.span,
                            format!("module '{mod_path}' has no trait '{}'", trait_seg.name),
                        );
                        None
                    }
                }
            }
            _ => {
                self.emit_error(
                    ErrorCode::E4002,
                    "Unsupported multi-segment trait path.",
                    path.span,
                    "expected 'Trait' or 'module.Trait'",
                );
                None
            }
        }
    }

    fn lower_impl(&mut self, imp: &ast::ImplDecl) -> HirImpl {
        let target_type = self.resolve_impl_target(&imp.target_type);
        self.current_self_ty = Some(target_type.clone());

        let mut trait_id = None;
        let mut trait_name = None;
        let mut inherited: Option<ResolvedTrait> = None;
        // The trait's own parameters stand for the type arguments of this implementation.
        let mut trait_subst = HashMap::from([("Self".to_string(), target_type.clone())]);

        if let Some(tpath) = &imp.trait_path
            && let Some(found) = self.resolve_trait_path(tpath)
        {
            let args: Vec<Ty> = imp
                .trait_generic_args
                .iter()
                .map(|arg| self.resolve_type(arg))
                .collect();
            let expected = found.generic_params.len();
            if args.len() == expected {
                trait_subst.extend(found.generic_params.iter().cloned().zip(args));
                inherited = Some(found.clone());
            } else {
                self.emit_error(
                    ErrorCode::E4003,
                    format!(
                        "Trait '{}' expects {expected} type argument(s), found {}.",
                        found.name,
                        args.len()
                    ),
                    tpath.span,
                    format!("expected {expected} type argument(s)"),
                );
            }
            trait_id = found.id;
            trait_name = Some(found.name);
        }

        self.check_bound_traits(&imp.generic_bounds);
        let bounds = self.impl_bounds(imp);
        let mut methods = Vec::with_capacity(imp.methods.len());
        let mut seen_methods: HashMap<String, ByteSpan> = HashMap::new();
        for (idx, m) in imp.methods.iter().enumerate() {
            if let Some(&prev_span) = seen_methods.get(&m.name.name) {
                self.emit_duplicate(&m.name.name, m.name.span, prev_span);
            } else {
                seen_methods.insert(m.name.name.clone(), m.name.span);
            }
            let mut sig = self.build_fn_sig(FnId(idx), m);
            sig.generic_bounds.extend(bounds.iter().cloned());
            let mut method = self.lower_fn(m, sig);
            if let Some(found) = &inherited {
                self.inherit_contracts(m, &mut method, found, &trait_subst);
            }
            methods.push(method);
        }

        // Validate trait conformance: missing required methods (E4010), unknown methods (E4008),
        // and signature compatibility (E4003 / E4001).
        if let (Some(tname), Some(req_methods)) =
            (&trait_name, inherited.as_ref().map(|found| &found.methods))
        {
            for m in &methods {
                let Some(req) = req_methods.iter().find(|rm| rm.name == m.sig.name) else {
                    self.emit_error(
                        ErrorCode::E4008,
                        format!(
                            "Method '{}' is not a member of trait '{tname}'.",
                            m.sig.name
                        ),
                        m.sig.span,
                        format!("trait '{tname}' does not declare method '{}'", m.sig.name),
                    );
                    continue;
                };

                if m.sig.params.len() != req.params.len() {
                    self.emit_error(
                        ErrorCode::E4003,
                        format!(
                            "Method '{}' in 'impl {tname} for {target_type}' has {} parameter(s), but trait '{tname}' expects {}.",
                            m.sig.name,
                            m.sig.params.len(),
                            req.params.len()
                        ),
                        m.sig.span,
                        format!("expected {} parameter(s)", req.params.len()),
                    );
                } else {
                    for (impl_p, req_p) in m.sig.params.iter().zip(req.params.iter()) {
                        // A call through the trait passes a variable's address exactly where the
                        // trait says `mut`.
                        if impl_p.is_mut != req_p.is_mut {
                            let (found, expected) = if req_p.is_mut {
                                ("is not 'mut'", "expected 'mut'")
                            } else {
                                ("is 'mut'", "expected no 'mut'")
                            };
                            self.emit_error(
                                ErrorCode::E4001,
                                format!(
                                    "Parameter '{}' of method '{}' in 'impl {tname} for {target_type}' {found}, unlike its declaration in trait '{tname}'.",
                                    impl_p.name, m.sig.name
                                ),
                                impl_p.span,
                                expected,
                            );
                        }
                        let expected_p_ty = req_p.ty.substitute(&trait_subst);
                        if !expected_p_ty.is_assignable_from(&impl_p.ty)
                            || !impl_p.ty.is_assignable_from(&expected_p_ty)
                        {
                            self.emit_error(
                                ErrorCode::E4001,
                                format!(
                                    "Parameter '{}' of method '{}' in 'impl {tname} for {target_type}' has type '{}', expected '{}'.",
                                    impl_p.name, m.sig.name, impl_p.ty, expected_p_ty
                                ),
                                impl_p.span,
                                format!("expected '{expected_p_ty}', found '{}'", impl_p.ty),
                            );
                        }
                    }
                }

                let expected_ret = req.return_type.substitute(&trait_subst);
                if !expected_ret.is_assignable_from(&m.sig.return_type)
                    || !m.sig.return_type.is_assignable_from(&expected_ret)
                {
                    self.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "Return type of method '{}' in 'impl {tname} for {target_type}' is '{}', expected '{}'.",
                            m.sig.name, m.sig.return_type, expected_ret
                        ),
                        m.sig.span,
                        format!("expected return type '{expected_ret}'"),
                    );
                }

                // A call through the trait checks `await` against the trait's signature.
                if m.sig.is_async != req.is_async {
                    let (found, expected) = if req.is_async {
                        ("is not async", "expected 'async fn'")
                    } else {
                        ("is async", "expected 'fn' without 'async'")
                    };
                    self.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "Method '{}' in 'impl {tname} for {target_type}' {found}, unlike its declaration in trait '{tname}'.",
                            m.sig.name
                        ),
                        m.sig.span,
                        expected,
                    );
                }
            }

            for req in req_methods {
                if !seen_methods.contains_key(&req.name) {
                    self.emit_error(
                        ErrorCode::E4010,
                        format!(
                            "Missing method '{}' in implementation of trait '{tname}' for '{target_type}'.",
                            req.name
                        ),
                        imp.span,
                        format!("missing required trait method '{}'", req.format_signature()),
                    );
                }
            }
        }

        self.current_self_ty = None;

        HirImpl {
            generic_params: imp.generic_params.iter().map(|g| g.name.clone()).collect(),
            trait_id,
            trait_name,
            target_type,
            methods,
            generic_bounds: bounds,
            functions: Vec::new(),
            span: imp.span,
        }
    }

    fn lower_struct(
        &mut self,
        s: &ast::StructDecl,
        id: StructId,
        functions: &mut ConditionFns,
    ) -> HirStruct {
        let mut hir_fields = Vec::with_capacity(s.fields.len());
        for f in &s.fields {
            let field_ty = self.resolve_type(&f.ty);
            let default = f.default.as_ref().map(|expr| {
                let mut ctx = BodyChecker::new(self, Ty::Unit);
                let mut checked = ctx.check_expr(expr, Some(&field_ty));
                ctx.expect_assignable(&field_ty, &checked.ty, checked.span, "field default value");
                coerce_optional(&mut checked, &field_ty);
                checked
            });
            hir_fields.push(HirStructField {
                is_pub: f.is_pub,
                name: f.name.name.clone(),
                ty: field_ty,
                default,
                span: f.span,
            });
        }

        let generic_params = s.generic_params.iter().map(|g| g.name.clone()).collect();
        let invariants = self.lower_invariants(s, &hir_fields, generic_params, functions);

        HirStruct {
            id,
            is_pub: s.is_pub,
            name: s.name.name.clone(),
            generic_params: s.generic_params.iter().map(|g| g.name.clone()).collect(),
            fields: hir_fields,
            invariants,
            span: s.span,
        }
    }

    fn lower_enum(&mut self, e: &ast::EnumDecl, id: EnumId) -> HirEnum {
        let mut variants = Vec::with_capacity(e.variants.len());
        for v in &e.variants {
            let kind = match &v.kind {
                ast::EnumVariantKind::Unit => HirEnumVariantKind::Unit,
                ast::EnumVariantKind::Tuple(tys) => {
                    HirEnumVariantKind::Tuple(tys.iter().map(|t| self.resolve_type(t)).collect())
                }
                ast::EnumVariantKind::Struct(fields) => {
                    let mut hir_fields = Vec::with_capacity(fields.len());
                    for f in fields {
                        let field_ty = self.resolve_type(&f.ty);
                        let default = f.default.as_ref().map(|expr| {
                            let mut ctx = BodyChecker::new(self, Ty::Unit);
                            let mut checked = ctx.check_expr(expr, Some(&field_ty));
                            ctx.expect_assignable(
                                &field_ty,
                                &checked.ty,
                                checked.span,
                                "variant field default value",
                            );
                            coerce_optional(&mut checked, &field_ty);
                            checked
                        });
                        hir_fields.push(HirStructField {
                            // A variant field is as visible as its enum (RFC-0028).
                            is_pub: true,
                            name: f.name.name.clone(),
                            ty: field_ty,
                            default,
                            span: f.span,
                        });
                    }
                    HirEnumVariantKind::Struct(hir_fields)
                }
            };
            variants.push(HirEnumVariant {
                name: v.name.name.clone(),
                kind,
                span: v.span,
            });
        }

        HirEnum {
            id,
            is_pub: e.is_pub,
            name: e.name.name.clone(),
            generic_params: e.generic_params.iter().map(|g| g.name.clone()).collect(),
            variants,
            span: e.span,
        }
    }

    fn lower_fn(&mut self, f: &ast::FnDecl, sig: FnSig) -> HirFn {
        self.check_bound_traits(&f.generic_bounds);
        let mut ctx = BodyChecker::for_signature(self, &sig);

        for (ast_p, hir_p) in f.params.iter().zip(sig.params.iter()) {
            if let Some(default) = &ast_p.default {
                if hir_p.is_mut {
                    ctx.lowerer.emit_error(
                        ErrorCode::E4003,
                        "A mutable parameter needs an explicit argument.",
                        default.span,
                        "default on a mutable parameter",
                    );
                }
                ctx.check_param_default(default, &hir_p.ty);
            } else if sig.params[..hir_p.local_id.0].iter().any(|p| p.has_default) {
                ctx.lowerer.emit_error(
                    ErrorCode::E4003,
                    "Required parameters must come before default parameters.",
                    hir_p.span,
                    "required parameter after a default",
                );
            }
        }

        // Check contracts (`requires` / `ensures`)
        let contracts = f
            .contracts
            .iter()
            .map(|clause| ctx.check_clause(clause))
            .collect();

        let expected_body_ty = if sig.return_type == Ty::Unit {
            None
        } else {
            Some(sig.return_type.clone())
        };
        let mut body = ctx.check_block(&f.body, expected_body_ty.as_ref());

        // Check implicit tail return value against function return type
        if let Some(tail) = body.tail_expr.as_deref_mut() {
            if sig.return_type != Ty::Unit && !expr_always_returns(tail) {
                ctx.expect_assignable(&sig.return_type, &tail.ty, tail.span, "return value");
                coerce_optional(tail, &sig.return_type);
                body.ty = tail.ty.clone();
            }
        } else if sig.return_type != Ty::Unit && !block_always_returns(&body) {
            ctx.lowerer.emit_error(
                ErrorCode::E4006,
                format!(
                    "Function '{}' must return a value of type '{}'.",
                    sig.name, sig.return_type
                ),
                f.body.span,
                format!("missing return value of type '{}'", sig.return_type),
            );
        }

        ctx.pop_scope();
        let locals = ctx.locals;

        HirFn {
            sig,
            locals,
            contracts,
            body,
        }
    }

    /// Synthesizes one function per declared default of this module's public functions,
    /// methods, structs and struct variants. Another module that omits the argument or field
    /// calls it, so the default resolves names here and runs on each call or construction.
    fn default_thunks(
        &mut self,
        program: &ast::Program,
        impls: &[HirImpl],
        structs: &[HirStruct],
        enums: &[HirEnum],
    ) -> Vec<HirFn> {
        let mut requests: Vec<DefaultThunk> = Vec::new();
        let mut fn_idx = 0;
        let mut impl_idx = 0;
        for item in &program.items {
            match item {
                ast::Item::Fn(f) => {
                    let sig = self.fn_sigs[fn_idx].clone();
                    fn_idx += 1;
                    if sig.is_pub {
                        requests.extend(param_default_thunks(f, &sig, &sig.name, &[]));
                    }
                }
                ast::Item::Impl(imp) => {
                    let hir_imp = &impls[impl_idx];
                    impl_idx += 1;
                    let type_name = hir_imp.target_type.method_owner();
                    for (i, (m, hir_m)) in imp.methods.iter().zip(&hir_imp.methods).enumerate() {
                        if hir_m.sig.is_pub || hir_imp.trait_name.is_some() {
                            let owner = match hir_imp.functions.get(i).copied().flatten() {
                                Some(id) => self.fn_sigs[id.0].name.clone(),
                                None => format!("{type_name}${}", hir_m.sig.name),
                            };
                            requests.extend(param_default_thunks(
                                m,
                                &hir_m.sig,
                                &owner,
                                &hir_imp.generic_params,
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        for (decl, hir) in program
            .items
            .iter()
            .filter_map(|item| match item {
                ast::Item::Struct(s) => Some(s),
                _ => None,
            })
            .zip(structs)
            .filter(|(_, hir)| hir.is_pub)
        {
            for (f, hir_f) in decl.fields.iter().zip(&hir.fields) {
                if let Some(default) = &f.default {
                    requests.push(DefaultThunk {
                        name: field_default_thunk_name(&hir.name, &hir_f.name),
                        what: "field default value",
                        generics: hir.generic_params.clone(),
                        bounds: Vec::new(),
                        ty: hir_f.ty.clone(),
                        expr: default.clone(),
                    });
                }
            }
        }
        for (decl, hir) in program
            .items
            .iter()
            .filter_map(|item| match item {
                ast::Item::Enum(e) => Some(e),
                _ => None,
            })
            .zip(enums)
            .filter(|(_, hir)| hir.is_pub)
        {
            for (v, hir_v) in decl.variants.iter().zip(&hir.variants) {
                let (ast::EnumVariantKind::Struct(fields), HirEnumVariantKind::Struct(hir_fields)) =
                    (&v.kind, &hir_v.kind)
                else {
                    continue;
                };
                for (f, hir_f) in fields.iter().zip(hir_fields) {
                    if let Some(default) = &f.default {
                        requests.push(DefaultThunk {
                            name: field_default_thunk_name(
                                &format!("{}.{}", hir.name, hir_v.name),
                                &hir_f.name,
                            ),
                            what: "variant field default value",
                            generics: hir.generic_params.clone(),
                            bounds: Vec::new(),
                            ty: hir_f.ty.clone(),
                            expr: default.clone(),
                        });
                    }
                }
            }
        }
        requests
            .into_iter()
            .map(|request| self.lower_default_thunk(request))
            .collect()
    }

    fn lower_default_thunk(&mut self, request: DefaultThunk) -> HirFn {
        // Only the type parameters the default's type mentions; the caller's expected type
        // binds them.
        let generic_params: Vec<String> = request
            .generics
            .into_iter()
            .filter(|g| {
                let erased = HashMap::from([(g.clone(), Ty::Error)]);
                request.ty.substitute(&erased) != request.ty
            })
            .collect();
        let generic_bounds = request
            .bounds
            .into_iter()
            .filter(|(g, _)| generic_params.contains(g))
            .collect();
        let sig = FnSig {
            inline_hint: false,
            contract_blocker: None,
            id: FnId(self.fn_sigs.len()),
            is_pub: false,
            is_async: false,
            name: request.name,
            generic_params,
            generic_bounds,
            params: Vec::new(),
            return_type: request.ty.clone(),
            contract_texts: Vec::new(),
            span: request.expr.span,
        };
        self.fn_sigs.push(sig.clone());
        let mut ctx = BodyChecker::new(self, request.ty.clone());
        ctx.active_generic_bounds = sig.generic_bounds.clone();
        ctx.push_scope();
        let value = ctx.check_default(&request.expr, &request.ty, request.what);
        ctx.pop_scope();
        HirFn {
            locals: ctx.locals,
            contracts: Vec::new(),
            body: HirBlock {
                stmts: Vec::new(),
                tail_expr: Some(Box::new(value)),
                ty: request.ty,
                span: request.expr.span,
                ends_return: false,
            },
            sig,
        }
    }

    fn lower_test(&mut self, t: &ast::TestDecl) -> HirTest {
        let mut ctx = BodyChecker::new(self, Ty::Unit);
        // A test runs outside every task, so its `await` waits for the call.
        ctx.async_depth = 1;
        ctx.push_scope();
        let body = ctx.check_block(&t.body, None);
        ctx.pop_scope();
        HirTest {
            name: t.name.clone(),
            locals: ctx.locals,
            body,
            span: t.span,
        }
    }

    fn resolve_type(&mut self, ty: &ast::TypeExpr) -> Ty {
        let resolved = self.resolve_type_kind(ty);
        if matches!(&resolved, Ty::Named { args, .. } if !args.is_empty()) {
            self.type_uses.push(TypeUse {
                ty: resolved.clone(),
                span: ty.span,
                is_value: false,
            });
        }
        resolved
    }

    /// Records the use of the struct or enum `name` of the module `export` in the path at `path`,
    /// or reports that it is private. `false` when the module has no such type.
    fn use_imported_type(
        &mut self,
        export: &ModuleExport,
        name: &ast::Ident,
        path: ByteSpan,
    ) -> bool {
        let structs = export.structs.get(&name.name);
        let enums = export.enums.get(&name.name);
        let (kind, is_pub, declaration) = match (structs, enums) {
            (Some((is_pub, s)), _) => ("struct", *is_pub, s.span),
            (None, Some((is_pub, e))) => ("enum", *is_pub, e.span),
            (None, None) => return false,
        };
        let module = export.module_path.as_str();
        if is_pub {
            self.record_definition(name.span, Some(module), declaration);
            self.record_api_use(path, Some(module), &ApiKey::Type(name.name.clone()));
        } else {
            let title = if kind == "struct" { "Struct" } else { "Enum" };
            self.emit_error(
                ErrorCode::E4011,
                format!(
                    "{title} '{}' from module '{module}' is private; mark it 'pub {kind}' to access it here.",
                    name.name
                ),
                name.span,
                format!("private {kind} cannot be accessed outside its module"),
            );
        }
        true
    }

    fn resolve_type_kind(&mut self, ty: &ast::TypeExpr) -> Ty {
        match &ty.kind {
            ast::TypeKind::SelfType => self.current_self_ty.clone().unwrap_or_else(|| Ty::Named {
                name: "Self".to_string(),
                args: Vec::new(),
            }),
            ast::TypeKind::Named { path, generic_args } => {
                let args: Vec<Ty> = generic_args.iter().map(|a| self.resolve_type(a)).collect();
                let canonical_name = self.canonicalize_trait_path_name(path);
                if let Some(expected) = self.type_arity(&canonical_name, ty.span)
                    && expected != args.len()
                {
                    self.emit_error(
                        ErrorCode::E4003,
                        format!(
                            "Type '{canonical_name}' expects {expected} type argument(s), found {}.",
                            args.len()
                        ),
                        ty.span,
                        format!("expected {expected} type argument(s)"),
                    );
                    return Ty::Error;
                }
                if canonical_name == crate::ty::TENSOR {
                    return self.resolve_tensor_type(args, ty.span);
                }
                if args.is_empty()
                    && (crate::ty::is_network_handle(&canonical_name)
                        || crate::ty::is_db_handle(&canonical_name))
                {
                    return Ty::Named {
                        name: canonical_name,
                        args,
                    };
                }
                if args.is_empty() && canonical_name == std_json::ERROR {
                    self.uses_json = true;
                    return std_json::error_ty();
                }
                if args.is_empty() && canonical_name == std_sys::IO_ERROR {
                    self.uses_io_error = true;
                    return std_sys::io_error_ty();
                }
                if args.is_empty() && canonical_name == std_sys::URL {
                    self.uses_url = true;
                    return Ty::Named {
                        name: canonical_name,
                        args,
                    };
                }
                if args.is_empty() && canonical_name == std_sys::PROCESS_OUTPUT {
                    self.uses_process_output = true;
                    return std_sys::process_output_ty();
                }
                if path.segments.len() == 2
                    && let Some((mod_path, _)) =
                        self.import_aliases.get(&path.segments[0].name).cloned()
                {
                    let sym_name = &path.segments[1].name;
                    if let Some(export) = self.registry.and_then(|r| r.get(&mod_path)) {
                        self.record_definition(
                            path.segments[0].span,
                            Some(&mod_path),
                            ByteSpan::default(),
                        );
                        if self.use_imported_type(export, &path.segments[1], path.span) {
                            return Ty::Named {
                                name: format!("{mod_path}.{sym_name}"),
                                args,
                            };
                        }
                        self.emit_error(
                            ErrorCode::E4002,
                            format!("Undefined type '{sym_name}' in module '{mod_path}'."),
                            path.segments[1].span,
                            format!("module '{mod_path}' has no type '{sym_name}'"),
                        );
                        return Ty::Error;
                    }
                    // A C struct with a `c_layout` is a record (FFI-6); others stay opaque.
                    if let Ok(ty) = self.c_struct_ty(&mod_path, sym_name) {
                        return ty;
                    }
                    return Ty::Named {
                        name: format!("{mod_path}.{sym_name}"),
                        args,
                    };
                }

                let full_name = path
                    .segments
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>()
                    .join(".");
                if let Some(ffi_ty) = self.resolve_ffi_type(&full_name, &args, ty.span) {
                    return ffi_ty;
                }
                if args.is_empty()
                    && let Some(prim) = Ty::from_primitive_name(&full_name)
                {
                    return prim;
                }
                if full_name == "Option" && args.len() == 1 {
                    return Ty::Optional(Box::new(args.into_iter().next().unwrap()));
                }
                if full_name == "Result" && args.len() == 2 {
                    let mut it = args.into_iter();
                    let ok = it.next().unwrap();
                    let err = it.next().unwrap();
                    return Ty::Result {
                        ok: Box::new(ok),
                        err: Box::new(err),
                    };
                }
                if (full_name == "std.arena.Pool"
                    || (full_name == "Pool" && !self.struct_map.contains_key("Pool")))
                    && args.len() == 1
                {
                    return Ty::Named {
                        name: "std.arena.Pool".to_string(),
                        args,
                    };
                }
                if (full_name == "std.arena.Id"
                    || (full_name == "Id" && !self.struct_map.contains_key("Id")))
                    && args.len() == 1
                {
                    return Ty::Named {
                        name: "std.arena.Id".to_string(),
                        args,
                    };
                }
                // Week 50 `std.time` scalars: `Duration` / `time.Duration` / `std.time.Duration`.
                for (short, full) in [
                    ("Duration", std_sys::DURATION),
                    ("Instant", std_sys::INSTANT),
                ] {
                    if args.is_empty()
                        && (full_name == full
                            || (full_name == short && !self.struct_map.contains_key(short)))
                    {
                        return Ty::Named {
                            name: full.to_string(),
                            args,
                        };
                    }
                }
                if let [ident] = path.segments.as_slice() {
                    self.record_named_type(ident);
                }
                Ty::Named {
                    name: full_name,
                    args,
                }
            }
            ast::TypeKind::List(elem) => Ty::List(Box::new(self.resolve_type(elem))),
            ast::TypeKind::Map { key, value } => Ty::Map {
                key: Box::new(self.resolve_type(key)),
                value: Box::new(self.resolve_type(value)),
            },
            ast::TypeKind::Tuple(elems) => {
                if elems.is_empty() {
                    Ty::Unit
                } else {
                    Ty::Tuple(elems.iter().map(|e| self.resolve_type(e)).collect())
                }
            }
            ast::TypeKind::Optional(inner) => Ty::Optional(Box::new(self.resolve_type(inner))),
            ast::TypeKind::Mut(inner) => Ty::Mut(Box::new(self.resolve_type(inner))),
            ast::TypeKind::Fn {
                params,
                return_type,
            } => Ty::Fn {
                params: params.iter().map(|p| self.resolve_type(p)).collect(),
                ret: Box::new(
                    return_type
                        .as_deref()
                        .map_or(Ty::Unit, |r| self.resolve_type(r)),
                ),
            },
            ast::TypeKind::Error => Ty::Error,
        }
    }

    /// How many type arguments the type `name` takes, or `None` when `name` is not a type this
    /// module can name or the type has its own check.
    fn type_arity(&self, name: &str, span: ByteSpan) -> Option<usize> {
        // A type parameter hides a type of the same name and takes no arguments.
        let is_parameter = self.generic_scopes.iter().any(|(scope, params)| {
            scope.start <= span.start
                && span.end <= scope.end
                && params.iter().any(|param| param.name == name)
        });
        if is_parameter {
            return Some(0);
        }
        if let Some(arity) = self.type_arities.get(name) {
            return Some(*arity);
        }
        if let Some((module, local)) = name.rsplit_once('.')
            && let Some(export) = self.registry.and_then(|r| r.get(module))
        {
            return export
                .structs
                .get(local)
                .map(|(_, s)| s.generic_params.len())
                .or_else(|| export.enums.get(local).map(|(_, e)| e.generic_params.len()));
        }
        match name {
            "Option" | "Pool" | "std.arena.Pool" | "Id" | "std.arena.Id" | "TaskHandle" => Some(1),
            "Result" => Some(2),
            "Duration" | std_sys::DURATION | "Instant" | std_sys::INSTANT | "TaskScope" => Some(0),
            _ if Ty::from_primitive_name(name).is_some() => Some(0),
            _ => None,
        }
    }

    fn equality_type_definitions(&self) -> (Vec<HirStruct>, Vec<HirEnum>) {
        let mut structs: Vec<_> = self
            .structs
            .iter()
            .map(|def| HirStruct {
                id: def.id,
                is_pub: false,
                name: def.name.clone(),
                generic_params: def.generic_params.clone(),
                fields: def
                    .fields
                    .iter()
                    .map(|field| HirStructField {
                        is_pub: false,
                        name: field.name.clone(),
                        ty: field.ty.clone(),
                        default: None,
                        span: field.span,
                    })
                    .collect(),
                invariants: Vec::new(),
                span: def.span,
            })
            .collect();
        let mut enums: Vec<_> = self
            .enums
            .iter()
            .map(|def| HirEnum {
                id: def.id,
                is_pub: false,
                name: def.name.clone(),
                generic_params: def.generic_params.clone(),
                variants: def
                    .variants
                    .iter()
                    .map(|variant| HirEnumVariant {
                        name: variant.name.clone(),
                        kind: match &variant.kind {
                            EnumVariantMetaKind::Unit => HirEnumVariantKind::Unit,
                            EnumVariantMetaKind::Tuple(types) => {
                                HirEnumVariantKind::Tuple(types.clone())
                            }
                            EnumVariantMetaKind::Struct(fields) => HirEnumVariantKind::Struct(
                                fields
                                    .iter()
                                    .map(|field| HirStructField {
                                        is_pub: false,
                                        name: field.name.clone(),
                                        ty: field.ty.clone(),
                                        default: None,
                                        span: field.span,
                                    })
                                    .collect(),
                            ),
                        },
                        span: variant.span,
                    })
                    .collect(),
                span: def.span,
            })
            .collect();
        let (imported_structs, imported_enums) = self.imported_types();
        structs.extend(imported_structs);
        enums.extend(imported_enums);
        (structs, enums)
    }

    fn has_generic_type_param(&self, ty: &Ty, span: ByteSpan) -> bool {
        let names: HashSet<&str> = self
            .generic_scopes
            .iter()
            .filter(|(scope, _)| scope.start <= span.start && span.end <= scope.end)
            .flat_map(|(_, params)| params.iter().map(|param| param.name.as_str()))
            .collect();
        fn contains(ty: &Ty, names: &HashSet<&str>) -> bool {
            match ty {
                Ty::Named { name, args } => {
                    names.contains(name.as_str()) || args.iter().any(|arg| contains(arg, names))
                }
                Ty::List(item) | Ty::Optional(item) | Ty::Mut(item) => contains(item, names),
                Ty::Map { key, value } => contains(key, names) || contains(value, names),
                Ty::Tuple(items) => items.iter().any(|item| contains(item, names)),
                Ty::Result { ok, err } => contains(ok, names) || contains(err, names),
                Ty::Fn { params, ret } => {
                    params.iter().any(|param| contains(param, names)) || contains(ret, names)
                }
                _ => false,
            }
        }
        contains(ty, &names)
    }

    fn lookup_struct_info(
        &self,
        canonical_type_name: &str,
    ) -> Option<(Vec<String>, Vec<StructFieldMeta>)> {
        let builtin = match canonical_type_name {
            std_json::ERROR => Some(std_json::error_struct()),
            std_sys::IO_ERROR => Some(std_sys::io_error_struct()),
            std_sys::URL => Some(std_sys::url_struct()),
            std_sys::PROCESS_OUTPUT => Some(std_sys::process_output_struct()),
            _ => None,
        };
        if let Some(builtin) = builtin {
            let fields = builtin.fields.iter().map(StructFieldMeta::from).collect();
            return Some((Vec::new(), fields));
        }
        if let Some(&sid) = self.struct_map.get(canonical_type_name) {
            let smeta = &self.structs[sid.0];
            return Some((smeta.generic_params.clone(), smeta.fields.clone()));
        }
        if let Some(def) = self.c_structs.get(canonical_type_name) {
            let fields = def.fields.iter().map(StructFieldMeta::from).collect();
            return Some((Vec::new(), fields));
        }
        if let Some(reg) = self.registry
            && let Some((mod_path, sym_name)) = canonical_type_name.rsplit_once('.')
            && let Some(export) = reg.get(mod_path)
            && let Some((_, hs)) = export.structs.get(sym_name)
        {
            let fields = hs.fields.iter().map(StructFieldMeta::from).collect();
            return Some((hs.generic_params.clone(), fields));
        }
        None
    }

    /// Reports a method of the struct `type_name` named like one of its function value fields
    /// (design decision D1).
    fn check_field_method_clash(&mut self, type_name: &str, methods: &[(String, ByteSpan)]) {
        let Some(&sid) = self.struct_map.get(type_name) else {
            return;
        };
        let fields = self.structs[sid.0].fields.clone();
        for (name, span) in methods {
            let Some(field) = fields
                .iter()
                .find(|f| f.name == *name && matches!(f.ty, Ty::Fn { .. }))
            else {
                continue;
            };
            self.diagnostics.push(
                Diagnostic::builder(
                    ErrorCode::E4004,
                    format!(
                        "Method '{name}' of '{type_name}' has the name of its function value field '{name}'."
                    ),
                )
                .with_span(self.source.diagnostic_span(
                    *span,
                    SpanRole::Primary,
                    Some(format!("rename the method or the field: 'value.{name}(...)' calls the field")),
                    true,
                ))
                .with_span(self.source.diagnostic_span(
                    field.span,
                    SpanRole::Secondary,
                    Some(format!("field '{name}: {}' is declared here", field.ty)),
                    false,
                ))
                .build(),
            );
        }
    }

    /// Reports a function without `self` of the enum `type_name` named like one of its variants:
    /// `Type.name(...)` means one of them.
    fn check_variant_clash(&mut self, type_name: &str, function: &ast::Ident) {
        let Some(&id) = self.enum_map.get(type_name) else {
            return;
        };
        let mut variants = self.enums[id.0].variants.iter();
        if let Some(variant) = variants.find(|v| v.name == function.name) {
            let span = variant.span;
            self.emit_duplicate(
                &format!("{type_name}.{}", function.name),
                function.span,
                span,
            );
        }
    }

    /// Reports a trait that `block` implements for a type a second time, and methods that an
    /// earlier block without a trait defines too. Blocks for different type arguments
    /// (`impl Box<i64>` and `impl Box<str>`) do not repeat each other.
    fn check_duplicate_impl(&mut self, earlier: &[ImplBlock], block: &ImplBlock) {
        let repeated: Vec<&ImplBlock> = earlier
            .iter()
            .filter(|other| {
                other.target.is_assignable_from(&block.target)
                    && block.target.is_assignable_from(&other.target)
            })
            .collect();
        if let Some((name, span)) = &block.trait_impl {
            let first = repeated
                .iter()
                .filter_map(|other| other.trait_impl.as_ref())
                .find(|(prev, _)| prev == name);
            if let Some((_, prev_span)) = first {
                let target = block.target.method_owner();
                self.emit_duplicate(&format!("impl {name} for {target}"), *span, *prev_span);
            }
            return;
        }
        for method in &block.methods {
            let first = repeated
                .iter()
                .filter(|other| other.trait_impl.is_none())
                .flat_map(|other| &other.methods)
                .find(|prev| prev.name == method.name);
            if let Some(prev) = first {
                self.emit_duplicate(&method.name, method.span, prev.span);
            }
        }
    }

    fn emit_duplicate(&mut self, name: &str, span: ByteSpan, prev_span: ByteSpan) {
        self.diagnostics.push(
            Diagnostic::builder(
                ErrorCode::E4004,
                format!("Duplicate definition of symbol '{name}'."),
            )
            .with_span(self.source.diagnostic_span(
                span,
                SpanRole::Primary,
                Some(format!("'{name}' is redefined here")),
                true,
            ))
            .with_span(self.source.diagnostic_span(
                prev_span,
                SpanRole::Secondary,
                Some(format!("previous definition of '{name}' is here")),
                false,
            ))
            .build(),
        );
    }

    fn emit_error(
        &mut self,
        code: ErrorCode,
        message: impl Into<String>,
        span: ByteSpan,
        label: impl Into<String>,
    ) {
        self.diagnostics.push(
            Diagnostic::builder(code, message)
                .with_span(self.source.diagnostic_span(
                    span,
                    SpanRole::Primary,
                    Some(label.into()),
                    true,
                ))
                .build(),
        );
    }
}

/// The trait that a path names.
#[derive(Clone)]
struct ResolvedTrait {
    /// `None` for a trait of another module and for a compiler-owned trait.
    id: Option<TraitId>,
    name: String,
    generic_params: Vec<String>,
    methods: Vec<FnSig>,
    /// The other module that declares it.
    module: Option<String>,
    contracts: Vec<TraitMethodContracts>,
}

/// An `impl` block, for finding definitions that another block repeats.
struct ImplBlock {
    /// The target type with the block's type parameters open.
    target: Ty,
    trait_impl: Option<(String, ByteSpan)>,
    methods: Vec<ast::Ident>,
}

// Share nested facts across aliases without copying the elements of flat lists.
struct ListShape {
    len: usize,
    rows: Vec<Option<std::rc::Rc<ListShape>>>,
}

struct BodyChecker<'a, 'b> {
    lowerer: &'b mut Lowerer<'a>,
    return_type: Ty,
    /// Whether the closure or `async` block being checked takes `return_type` from its own
    /// `return`s, because its context expects no complete type.
    return_open: bool,
    /// The target of the assignment being checked.
    assigned: Option<ByteSpan>,
    /// The right operand of the `==` being checked: a comparison does not box values, unlike
    /// the other uses of an expected type.
    compared: Option<ByteSpan>,
    /// Whether that body has a `return` or `?`.
    body_returns: bool,
    /// The type of `result`, in an `ensures` clause.
    ensures_result: Option<Ty>,
    /// Set while checking a condition that becomes a function.
    clause_parts: Option<trait_contracts::ClauseParts>,
    active_generic_bounds: Vec<(String, String)>,
    locals: Vec<LocalInfo>,
    scopes: Vec<HashMap<String, LocalId>>,
    local_consts: Vec<HashMap<String, ConstSymbol>>,
    /// Nesting depth of `async fn` bodies and `async { }` blocks; `await` needs it above 0.
    async_depth: usize,
    /// The async function the call being checked resolved to (see `lower/async_calls.rs`).
    async_callee: Option<String>,
    /// The call that is the operand of the `await` being checked.
    awaited_call: Option<ByteSpan>,
    /// The call that is the whole body of the task closure being checked.
    task_body_call: Option<ByteSpan>,
    active_defaults: Vec<ByteSpan>,
    /// `let cb = ffi.callback(f, user_data: N)` locals with their `N` (FFI-7).
    callback_user_data: HashMap<LocalId, u32>,
    // Immutable locals only. Mutable bindings cannot carry facts across calls or joins.
    list_shapes: HashMap<LocalId, std::rc::Rc<ListShape>>,
    integer_values: HashMap<LocalId, i64>,
    unreachable_bounds: bool,
    /// Pairs of bindings that hold the same value while its type is still open (`let z = out`
    /// with `let out = none`): whatever one learns, the other learns too.
    open_copies: Vec<(LocalId, LocalId)>,
}

impl<'a, 'b> BodyChecker<'a, 'b> {
    fn new(lowerer: &'b mut Lowerer<'a>, return_type: Ty) -> Self {
        Self {
            lowerer,
            return_type,
            return_open: false,
            assigned: None,
            compared: None,
            body_returns: false,
            ensures_result: None,
            clause_parts: None,
            active_generic_bounds: Vec::new(),
            locals: Vec::new(),
            scopes: Vec::new(),
            local_consts: Vec::new(),
            async_depth: 0,
            async_callee: None,
            awaited_call: None,
            task_body_call: None,
            active_defaults: Vec::new(),
            callback_user_data: HashMap::new(),
            list_shapes: HashMap::new(),
            integer_values: HashMap::new(),
            unreachable_bounds: false,
            open_copies: Vec::new(),
        }
    }

    /// A checker for the contracts and the body of a function, with its parameters in scope.
    fn for_signature(lowerer: &'b mut Lowerer<'a>, sig: &FnSig) -> Self {
        let mut ctx = Self::new(lowerer, sig.return_type.clone());
        ctx.active_generic_bounds = sig.generic_bounds.clone();
        ctx.async_depth = usize::from(sig.is_async);
        ctx.push_scope();
        for p in &sig.params {
            ctx.add_local(
                p.name.clone(),
                p.is_mut,
                p.ty.clone(),
                p.span,
                BindingOrigin::Param {
                    insert_mut_at: p.insert_mut_at,
                },
            );
        }
        ctx
    }

    /// Checks a `requires` or `ensures` clause of the function whose parameters are in scope.
    fn check_clause(&mut self, clause: &ast::ContractClause) -> HirContract {
        // A clause has no function to return from: `return` and `?` are `E4030`.
        let return_type = std::mem::replace(&mut self.return_type, Ty::Error);
        self.ensures_result =
            (clause.kind == ast::ContractKind::Ensures).then(|| return_type.clone());
        let condition = self.check_expr(&clause.condition, Some(&Ty::Bool));
        self.expect_assignable(
            &Ty::Bool,
            &condition.ty,
            condition.span,
            "contract condition",
        );
        self.ensures_result = None;
        self.return_type = return_type;
        HirContract {
            kind: clause.kind,
            condition,
            raw_text: clause.raw_text.clone(),
            span: clause.span,
            inherited: None,
        }
    }

    /// Narrows a binding whose type is still open (`let out = none`, `Ok(x)`, `Err(e)`, `[]`,
    /// `{:}`) to the type a use expects: a `return`, a tail, an annotated `let`, an argument, a
    /// field, an element, a branch or an assignment. The copies made from it while it was open
    /// learn the same type, so every binding is stored and released with one layout. Returns
    /// whether the binding changed.
    fn learn_local_ty(&mut self, id: LocalId, ty: &Ty) -> bool {
        let current = &self.locals[id.0].ty;
        // A plain value in a `T?` slot is boxed as `Some(value)` (P13): it learns `T`.
        if let Ty::Optional(inner) = ty
            && !matches!(current, Ty::Optional(_))
        {
            return self.learn_local_ty(id, &inner.clone());
        }
        if !current.contains_error() || !same_constructor(current, ty) {
            return false;
        }
        let Some(learned) = unify_branch_types(current, ty) else {
            return false;
        };
        if learned == *current {
            return false;
        }
        self.locals[id.0].ty = learned.clone();
        let copies: Vec<LocalId> = self
            .open_copies
            .iter()
            .filter_map(|&(a, b)| match (a == id, b == id) {
                (true, _) => Some(b),
                (_, true) => Some(a),
                _ => None,
            })
            .collect();
        for copy in copies {
            self.learn_local_ty(copy, &learned);
        }
        true
    }

    /// [`Self::learn_local_ty`] for each binding an `if`/`match` branch yields as its value
    /// once the branches unified to `ty`.
    fn learn_branch_locals(&mut self, expr: &HirExpr, ty: &Ty) {
        match &expr.kind {
            HirExprKind::Local(id) => {
                self.learn_local_ty(*id, ty);
            }
            HirExprKind::Block(block) => {
                if let Some(tail) = &block.tail_expr {
                    self.learn_branch_locals(tail, ty);
                }
            }
            HirExprKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                if let Some(tail) = &then_branch.tail_expr {
                    self.learn_branch_locals(tail, ty);
                }
                if let Some(else_branch) = else_branch {
                    self.learn_branch_locals(else_branch, ty);
                }
            }
            HirExprKind::Match { arms, .. } => {
                for arm in arms {
                    self.learn_branch_locals(&arm.body, ty);
                }
            }
            _ => {}
        }
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
        self.local_consts.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
        self.local_consts.pop();
    }

    fn lookup_local_const(&self, name: &str) -> Option<&ConstSymbol> {
        for scope in self.local_consts.iter().rev() {
            if let Some(c) = scope.get(name) {
                return Some(c);
            }
        }
        None
    }

    fn validate_const_initializer(&mut self, decl_span: ByteSpan, expr: &HirExpr) {
        self.validate_const_expr(expr);
        self.evaluate_const(decl_span, expr);
    }

    fn evaluate_const(&mut self, decl_span: ByteSpan, expr: &HirExpr) {
        match eval_const_expr(expr, &|name, span| self.lowerer.const_value(name, span)) {
            Ok(value) => {
                self.lowerer.const_values.insert(decl_span, value);
            }
            Err(error) => {
                if let Some(diag) = error.arithmetic_diagnostic(self.lowerer.source) {
                    self.lowerer.diagnostics.push(diag);
                }
            }
        }
    }

    fn validate_const_expr(&mut self, expr: &HirExpr) {
        match &expr.kind {
            HirExprKind::IntLit(_)
            | HirExprKind::FloatLit(_)
            | HirExprKind::StringLit(_)
            | HirExprKind::BoolLit(_)
            | HirExprKind::NoneLit
            | HirExprKind::ConstRef { .. }
            | HirExprKind::Error => {}
            HirExprKind::Unary { op, operand } => {
                if matches!(op, ast::UnaryOp::Await) {
                    self.lowerer.emit_error(
                        ErrorCode::E4007,
                        "'await' cannot be used inside a compile-time 'const' initializer.",
                        expr.span,
                        "non-constant expression",
                    );
                } else {
                    self.validate_const_expr(operand);
                }
            }
            HirExprKind::Binary { left, right, .. } => {
                self.validate_const_expr(left);
                self.validate_const_expr(right);
            }
            HirExprKind::Call {
                callee: HirCallee::BuiltinCast(_) | HirCallee::BuiltinSome,
                args,
            } => {
                for a in args {
                    self.validate_const_expr(a);
                }
            }
            HirExprKind::Call {
                callee: HirCallee::BuiltinClamp(receiver),
                args,
            } => {
                self.validate_const_expr(receiver);
                for arg in args {
                    self.validate_const_expr(arg);
                }
            }
            HirExprKind::Call {
                callee: HirCallee::BuiltinFloatUnary(_, receiver),
                args,
            } if args.is_empty() => self.validate_const_expr(receiver),
            HirExprKind::Call {
                callee: HirCallee::BuiltinFloatMinMax { receiver, .. },
                args,
            } if args.len() == 1 => {
                self.validate_const_expr(receiver);
                self.validate_const_expr(&args[0]);
            }
            _ => {
                self.lowerer.emit_error(
                    ErrorCode::E4007,
                    "Initializer of 'const' must be a compile-time constant expression.",
                    expr.span,
                    "not a compile-time constant expression",
                );
            }
        }
    }

    fn add_local(
        &mut self,
        name: String,
        is_mut: bool,
        ty: Ty,
        decl_span: ByteSpan,
        origin: BindingOrigin,
    ) -> LocalId {
        let id = LocalId(self.locals.len());
        self.locals.push(LocalInfo {
            id,
            name: name.clone(),
            is_mut,
            ty,
            decl_span,
            origin,
            borrowed: false,
            inline_arg: false,
        });
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name, id);
        }
        id
    }

    fn check_range(
        &mut self,
        start: &ast::Expr,
        end: &ast::Expr,
        step: Option<&ast::Expr>,
        span: ByteSpan,
    ) -> HirRange {
        let start = self.check_expr(start, None);
        let end = self.check_expr(end, Some(&start.ty));
        self.expect_assignable(&start.ty, &end.ty, end.span, "range endpoint");
        let step = step.map(|step| {
            let checked = self.check_expr(step, Some(&start.ty));
            self.expect_assignable(&start.ty, &checked.ty, checked.span, "range step");
            if self.known_integer(&checked) == Some(0) {
                self.lowerer.emit_error(
                    ErrorCode::E4001,
                    "Range step cannot be zero.",
                    checked.span,
                    "use a nonzero step",
                );
            }
            checked
        });
        if !start.ty.is_int() {
            self.lowerer.emit_error(
                ErrorCode::E4001,
                format!(
                    "Range endpoints must have an integer type, found '{}'.",
                    start.ty
                ),
                start.span,
                "use an integer range",
            );
        }
        let ty = start.ty.clone();
        HirRange {
            start,
            end,
            step,
            ty,
            span,
        }
    }

    fn lookup_local(&self, name: &str) -> Option<&LocalInfo> {
        for scope in self.scopes.iter().rev() {
            if let Some(&id) = scope.get(name) {
                return Some(&self.locals[id.0]);
            }
        }
        None
    }

    /// `E4008` for `value.method(args)` when several traits of the type `name` declare `method`.
    fn report_ambiguous_method(
        &mut self,
        name: &str,
        method: &ast::Ident,
        traits: &BTreeSet<&str>,
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        let traits: Vec<String> = traits.iter().map(|t| format!("'{t}'")).collect();
        self.lowerer.emit_error(
            ErrorCode::E4008,
            format!(
                "Method '{}' of '{name}' is ambiguous: traits {} declare it.",
                method.name,
                traits.join(" and ")
            ),
            method.span,
            "call it in a generic function whose bound names one of the traits",
        );
        for arg in args {
            self.check_expr(arg, None);
        }
        HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::Error,
            span,
        }
    }

    /// The struct or enum that `expr` names (`Point`, `lib.Point`), and whether it is an enum
    /// with the variant `member`.
    fn named_type(&self, expr: &ast::Expr, member: &str) -> Option<(String, bool)> {
        match &expr.kind {
            ast::ExprKind::Ident(id) => {
                let lowerer = &self.lowerer;
                if self.lookup_local(&id.name).is_some()
                    || lowerer.const_map.contains_key(&id.name)
                    || lowerer.fn_map.contains_key(&id.name)
                {
                    return None;
                }
                let variant = match lowerer.enum_map.get(&id.name) {
                    Some(id) => {
                        let mut variants = lowerer.enums[id.0].variants.iter();
                        variants.any(|v| v.name == member)
                    }
                    None => {
                        lowerer.struct_map.get(&id.name)?;
                        false
                    }
                };
                Some((id.name.clone(), variant))
            }
            ast::ExprKind::Field { base, field } => {
                let ast::ExprKind::Ident(alias) = &base.kind else {
                    return None;
                };
                if self.lookup_local(&alias.name).is_some() {
                    return None;
                }
                let (module, _) = self.lowerer.import_aliases.get(&alias.name)?;
                let export = self.lowerer.registry?.get(module)?;
                let variant = match export.enums.get(&field.name) {
                    Some((_, e)) => e.variants.iter().any(|v| v.name == member),
                    None => {
                        export.structs.get(&field.name)?;
                        false
                    }
                };
                Some((format!("{module}.{}", field.name), variant))
            }
            _ => None,
        }
    }

    /// Records the use of the type that `expr` names (see [`Self::named_type`]).
    fn use_type(&mut self, expr: &ast::Expr) {
        match &expr.kind {
            ast::ExprKind::Ident(id) => {
                let lowerer = &mut *self.lowerer;
                let declaration = match lowerer.struct_map.get(&id.name) {
                    Some(id) => Some(lowerer.structs[id.0].span),
                    None => lowerer
                        .enum_map
                        .get(&id.name)
                        .map(|id| lowerer.enums[id.0].span),
                };
                if let Some(declaration) = declaration {
                    lowerer.record_definition(id.span, None, declaration);
                    lowerer.record_api_use(id.span, None, &ApiKey::Type(id.name.clone()));
                }
            }
            ast::ExprKind::Field { base, field } => {
                if let ast::ExprKind::Ident(alias) = &base.kind
                    && let Some((module, _)) = self.lowerer.import_aliases.get(&alias.name)
                    && let Some(export) = self.lowerer.registry.and_then(|r| r.get(module))
                {
                    let module = module.clone();
                    self.lowerer
                        .record_definition(alias.span, Some(&module), ByteSpan::default());
                    self.lowerer.use_imported_type(export, field, expr.span);
                }
            }
            _ => {}
        }
    }

    /// `Type.name(args)`: a call of a function without `self` that an `impl` of `Type` declares
    /// (ADR-0029). `None` when `base` names no type, or the call constructs an enum variant.
    fn check_associated_call(
        &mut self,
        base: &ast::Expr,
        field: &ast::Ident,
        generic_args: &[Ty],
        args: &[ast::Expr],
        span: ByteSpan,
        expect_ty: Option<&Ty>,
    ) -> Option<HirExpr> {
        let (name, is_variant) = self.named_type(base, &field.name)?;
        if is_variant {
            return None;
        }
        let candidates: Vec<MethodMeta> = self
            .lowerer
            .type_methods
            .get(&name)
            .into_iter()
            .flatten()
            .filter(|m| m.sig.name == field.name)
            .cloned()
            .collect();
        let own: Vec<&MethodMeta> = candidates
            .iter()
            .filter(|m| m.trait_name.is_none())
            .collect();
        let found: Vec<&MethodMeta> = if own.is_empty() {
            candidates.iter().collect()
        } else {
            own
        };
        let (message, label) = match found.as_slice() {
            // An unknown name after an enum is reported as an unknown variant.
            [] if self.lowerer.lookup_enum_shape(&name).is_some() => {
                return None;
            }
            [] => (
                format!("Unknown function '{}' of type '{name}'.", field.name),
                format!("no 'impl' of '{name}' declares '{}'", field.name),
            ),
            [method] if method.has_self() => (
                format!("Method '{}' of '{name}' needs a value.", field.name),
                format!("call it on a value: 'value.{}(...)'", field.name),
            ),
            [method] => {
                self.use_type(base);
                return Some(self.call_associated(
                    method,
                    &name,
                    field,
                    generic_args,
                    args,
                    span,
                    expect_ty,
                ));
            }
            _ => (
                format!("Function '{}' of '{name}' is ambiguous.", field.name),
                format!("{} 'impl' blocks of '{name}' declare it", found.len()),
            ),
        };
        self.lowerer
            .emit_error(ErrorCode::E4008, message, field.span, label);
        for arg in args {
            self.check_expr(arg, None);
        }
        Some(HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::Error,
            span,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn call_associated(
        &mut self,
        method: &MethodMeta,
        type_name: &str,
        field: &ast::Ident,
        generic_args: &[Ty],
        args: &[ast::Expr],
        span: ByteSpan,
        expect_ty: Option<&Ty>,
    ) -> HirExpr {
        self.record_method_use(method, type_name, field);
        // The type's parameters come before the function's own.
        let mut sig = method.sig.clone();
        sig.generic_params
            .splice(0..0, method.impl_generic_params.iter().cloned());
        let defaults = match &method.module {
            Some(module) => method.defaults_in(module),
            None => DefaultSource::Local,
        };
        let (args, ty, param_muts) = self.check_sig_call_args(
            &sig,
            generic_args,
            args,
            span,
            HashMap::new(),
            defaults,
            expect_ty,
            field.span,
        );
        let callee = match method.function.clone() {
            Some(HirCallee::ImportedFunction { module, name, .. }) => HirCallee::ImportedFunction {
                module,
                name,
                param_muts,
            },
            Some(callee) => callee,
            None => unreachable!("a method without 'self' is a function"),
        };
        HirExpr {
            kind: HirExprKind::Call { callee, args },
            ty,
            span,
        }
    }

    /// Records the use of the field `meta` of the struct `type_name` at `field`, or reports that
    /// it is private (RFC-0028).
    fn record_field_use(&mut self, meta: &StructFieldMeta, type_name: &str, field: &ast::Ident) {
        if !meta.is_accessible(type_name) {
            self.lowerer.emit_error(
                ErrorCode::E4011,
                format!(
                    "Field '{}' of '{type_name}' is private; mark it 'pub' to access it here.",
                    field.name
                ),
                field.span,
                "private field cannot be accessed outside its defining module",
            );
            return;
        }
        let module = type_name.rsplit_once('.').map(|(module, _)| module);
        self.lowerer
            .record_definition(field.span, module, meta.span);
    }

    /// Records the use of `method` of `type_name` at `field`, or reports that it is private.
    fn record_method_use(&mut self, method: &MethodMeta, type_name: &str, field: &ast::Ident) {
        if method.module.is_some() && !method.is_pub {
            self.lowerer.emit_error(
                ErrorCode::E4011,
                format!(
                    "Method '{}' on '{type_name}' is private; mark it 'pub fn' to call it here.",
                    field.name
                ),
                field.span,
                "private method cannot be called outside its defining module",
            );
            return;
        }
        self.lowerer
            .record_definition(field.span, method.module.as_deref(), method.sig.span);
        self.lowerer.record_method_api_use(field.span, method);
    }

    /// `value.name(args)` where `name` has no `self`.
    fn report_receiver(
        &mut self,
        owner: &str,
        base: &ast::Expr,
        field: &ast::Ident,
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        let source = self.lowerer.source;
        // `lib.Point` is spelled with the alias of the import.
        let alias = owner.rsplit_once('.').and_then(|(module, ty)| {
            let aliases = &self.lowerer.import_aliases;
            let (alias, _) = aliases.iter().find(|(_, (path, _))| path == module)?;
            Some(format!("{alias}.{ty}"))
        });
        let ty = alias.unwrap_or_else(|| owner.to_string());
        let name = &field.name;
        let is_param = self.active_generic_bounds.iter().any(|(p, _)| p == owner);
        let label = if is_param {
            "a type parameter has no functions; call it on a type that implements the trait".into()
        } else {
            format!("write '{ty}.{name}(...)'")
        };
        let mut diagnostic = Diagnostic::builder(
            ErrorCode::E4008,
            format!("Function '{name}' of '{owner}' has no 'self'; call it on the type."),
        )
        .with_span(source.diagnostic_span(
            field.span,
            SpanRole::Primary,
            Some(label),
            true,
        ));
        if !is_param {
            diagnostic = diagnostic.with_patch(avocet_diag::Patch {
                patch_id: "p1".into(),
                title: format!("Call '{ty}.{name}'"),
                strategy: "call_on_type".into(),
                confidence: 0.9,
                // The receiver expression is not evaluated any more.
                safe_auto_apply: false,
                hint: None,
                edits: vec![source.text_edit(base.span, &ty)],
            });
        }
        self.lowerer.diagnostics.push(diagnostic.build());
        for arg in args {
            self.check_expr(arg, None);
        }
        HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::Error,
            span,
        }
    }

    /// The methods named `name` that `impl` blocks declare for values of type `ty`.
    fn declared_methods(&self, ty: &Ty, name: &str) -> Vec<&MethodMeta> {
        self.lowerer
            .type_methods
            .get(&ty.method_owner())
            .into_iter()
            .flatten()
            .filter(|m| m.sig.name == name && m.applies_to(ty))
            .collect()
    }

    fn display_show_call(&self, value: HirExpr) -> Option<HirExpr> {
        let is_show = |sig: &FnSig| {
            sig.name == "show"
                && sig.params.len() == 1
                && sig.params[0].is_self
                && sig.return_type == Ty::Str
        };
        let is_display = |trait_name: &str| trait_name.rsplit('.').next() == Some("Display");
        // A type parameter prints when one of its bounds is `Display`.
        let bounds = self
            .active_generic_bounds
            .iter()
            .filter(|(param, bound)| {
                value.ty.named_type_name() == Some(param.as_str()) && is_display(bound)
            })
            .filter_map(|(_, bound)| {
                let methods = self.lowerer.lookup_trait_methods(bound)?;
                Some(MethodMeta {
                    is_pub: true,
                    module: None,
                    trait_name: Some(bound.clone()),
                    impl_generic_params: Vec::new(),
                    target_type: value.ty.clone(),
                    sig: methods.into_iter().find(is_show)?,
                    function: None,
                })
            });
        let impls = self
            .declared_methods(&value.ty, "show")
            .into_iter()
            .filter(|m| m.trait_name.as_deref().is_some_and(is_display) && is_show(&m.sig))
            .cloned();
        // The first by name when several modules' `Display` traits apply.
        let show = bounds
            .chain(impls)
            .min_by(|a, b| a.trait_name.cmp(&b.trait_name))?;
        let span = value.span;
        let (callee, args) = show.call(value, Vec::new(), Vec::new());
        Some(HirExpr {
            kind: HirExprKind::Call { callee, args },
            ty: Ty::Str,
            span,
        })
    }

    fn check_printable_value(&mut self, value: HirExpr, context: &str) -> HirExpr {
        if value.ty.is_error() || value.ty.is_numeric() || matches!(value.ty, Ty::Str | Ty::Bool) {
            return value;
        }
        // A `Duration` prints as `d.to_str()` (`1.5s`, `250ms`).
        if value.ty == std_sys::duration_ty() {
            let b = core_methods::B { span: value.span };
            return b.method(value, "to_str", Vec::new(), Ty::Str);
        }
        if let Some(formatted) = self.display_show_call(value.clone()) {
            return formatted;
        }
        self.lowerer.emit_error(
            ErrorCode::E4001,
            format!(
                "Cannot print value of type '{}' in {context}; expected str, a number, bool, or a type that implements 'Display'.",
                value.ty
            ),
            value.span,
            "implement 'Display' with 'fn show(self) -> str'",
        );
        HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::Error,
            span: value.span,
        }
    }

    /// `print(value)` and `println(value)`, also spelled `std.io.print` and `std.io.println`.
    pub(super) fn check_print_call(
        &mut self,
        name: &str,
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        let mut lowered_args: Vec<HirExpr> =
            args.iter().map(|a| self.check_expr(a, None)).collect();
        if lowered_args.len() != 1 {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                format!(
                    "'{}' expects 1 argument, found {}.",
                    name,
                    lowered_args.len()
                ),
                span,
                "expected 1 argument",
            );
        } else {
            lowered_args[0] = self.check_printable_value(lowered_args[0].clone(), "print output");
            if lowered_args[0].ty == Ty::U64 {
                lowered_args[0] = Self::u64_to_string(lowered_args[0].clone());
            }
        }
        HirExpr {
            kind: HirExprKind::Call {
                callee: HirCallee::BuiltinPrint {
                    newline: name == "println",
                },
                args: lowered_args,
            },
            ty: Ty::Unit,
            span,
        }
    }

    /// A use of a constant. The backends keep constants as single words, so an optional one is
    /// built from its value where it is used. The target of an assignment stays a constant,
    /// which reports the assignment.
    fn const_ref(&self, name: String, decl_span: ByteSpan, ty: Ty, span: ByteSpan) -> HirExpr {
        if matches!(ty, Ty::Optional(_))
            && self.assigned != Some(span)
            && let Some(value) = self.lowerer.const_value(&name, decl_span)
            && let Some(mut literal) = crate::const_eval::const_literal(&value, &ty)
        {
            set_literal_span(&mut literal, span);
            return literal;
        }
        HirExpr {
            kind: HirExprKind::ConstRef { name, decl_span },
            ty,
            span,
        }
    }

    /// Records how the `==` or `!=` at `span` compares two values of type `ty`, or reports at
    /// `err_span` that the type has no equality.
    fn plan_equality(
        &mut self,
        op: ast::BinaryOp,
        ty: &Ty,
        span: ByteSpan,
        compares_none: bool,
        err_span: ByteSpan,
    ) {
        let generic = self.lowerer.has_generic_type_param(ty, span);
        self.lowerer.value_eq_requirements.insert(
            span,
            crate::value_eq::ValueEqRequirement {
                op,
                operand_ty: ty.clone(),
                span,
                // A comparison with `none` reads only the tag, so a generic one asks nothing of
                // its payload type, like the concrete case below.
                deferred: generic && !compares_none,
            },
        );
        if generic || compares_none {
            return;
        }
        let (structs, enums) = self.lowerer.equality_type_definitions();
        match crate::value_eq::ValueEqPlan::build(ty, &structs, &enums).and_then(|plan| {
            plan.validate_current_lowering()?;
            Ok(plan)
        }) {
            Ok(plan) => {
                self.lowerer.value_eq_plans.insert(span, plan);
            }
            Err(error) => {
                let op = if op == ast::BinaryOp::Eq { "==" } else { "!=" };
                self.lowerer.emit_error(
                    ErrorCode::E4001,
                    format!("Equality operator '{op}' is not supported: {error}."),
                    err_span,
                    error.to_string(),
                );
            }
        }
    }

    /// Whether an `impl` of `ty`, or a bound of the type parameter `ty`, declares `method`.
    fn declares_method(&self, ty: &Ty, method: &str) -> bool {
        let Some(name) = ty.named_type_name() else {
            return false;
        };
        self.lowerer
            .type_methods
            .get(name)
            .is_some_and(|methods| methods.iter().any(|m| m.sig.name == method))
            || self.active_generic_bounds.iter().any(|(param, bound)| {
                param == name
                    && self
                        .lowerer
                        .lookup_trait_methods(bound)
                        .is_some_and(|methods| methods.iter().any(|m| m.name == method))
            })
    }

    /// `x.clone()`: values are independent already, so the copy is the value itself. The block
    /// makes it a temporary, which a `mut` parameter does not accept in place of `x`.
    fn check_clone(
        &mut self,
        value: HirExpr,
        method: &ast::Ident,
        args: &[ast::Expr],
        span: ByteSpan,
    ) -> HirExpr {
        self.check_args(method, args, &[]);
        if value.ty.named_type_name().is_some_and(|name| {
            matches!(
                name,
                avocet_ffi::FFI_VIEW | avocet_ffi::FFI_PIN_GUARD | "TaskHandle" | "TaskScope"
            )
        }) {
            self.lowerer.emit_error(
                ErrorCode::E4008,
                format!("A value of type '{}' cannot be cloned.", value.ty),
                method.span,
                "it belongs to its scope",
            );
        }
        let ty = value.ty.clone();
        HirExpr {
            kind: HirExprKind::Block(HirBlock {
                stmts: Vec::new(),
                tail_expr: Some(Box::new(value)),
                ty: ty.clone(),
                span,
                ends_return: false,
            }),
            ty,
            span,
        }
    }

    fn u64_to_string(value: HirExpr) -> HirExpr {
        let span = value.span;
        let spec = HirExpr {
            kind: HirExprKind::StringLit(String::new()),
            ty: Ty::Str,
            span,
        };
        core_methods::B { span }.method(value, "__fmt", vec![spec], Ty::Str)
    }

    fn expect_assignable(&mut self, expected: &Ty, actual: &Ty, span: ByteSpan, context: &str) {
        if expected.is_assignable_from(actual) {
            return;
        }
        if self.ffi_mismatch_deferred(expected, actual, context) {
            return;
        }
        let fix = classify_type_mismatch_fix(expected, actual, &self.return_type);
        let diag = build_type_mismatch(
            self.lowerer.source,
            context,
            &expected.to_string(),
            &actual.to_string(),
            span,
            fix,
        );
        self.lowerer.diagnostics.push(diag);
    }

    /// The type a `return` or `?` leaves the enclosing body with: a body without an expected
    /// type takes it from the first one, and later ones fill what it left open (`Ok(1)`, then
    /// `Err("x")`).
    fn learn_return(&mut self, ty: &Ty) {
        self.body_returns = true;
        if self.return_open
            && let Some(unified) = unify_branch_types(&self.return_type, ty)
        {
            self.return_type = unified;
        }
    }

    /// Checks the body of a closure or an `async` block. Its `return` and `?` leave the body, not
    /// the enclosing function, so they have the body's type: the one the context expects, or
    /// the one the body itself decides.
    fn check_returning_body(
        &mut self,
        expect_ty: Option<&Ty>,
        check: impl Fn(&mut Self, Option<&Ty>) -> HirExpr,
    ) -> HirExpr {
        let outer = (
            self.return_type.clone(),
            self.return_open,
            self.body_returns,
        );
        let open = expect_ty.is_none_or(Ty::contains_error);
        self.return_type = expect_ty.cloned().unwrap_or(Ty::Error);
        self.return_open = open;
        self.body_returns = false;
        let reported = self.lowerer.diagnostics.len();
        let mut body = check(self, expect_ty);
        if self.body_returns && open {
            let falls_through = !expr_always_returns(&body)
                && !matches!(&body.kind, HirExprKind::Block(b) | HirExprKind::AsyncBlock(b)
                    if b.tail_expr.is_none() || block_always_returns(b));
            if falls_through {
                self.learn_return(&body.ty.clone());
            }
            // `return Ok(1)` alone leaves the error type open. The body's value usually leaves
            // the enclosing function too, so its return type fills the gap when it fits.
            if self.return_type.contains_error()
                && let Some(filled) = unify_branch_types(&self.return_type, &outer.0)
                && !matches!(self.return_type, Ty::Error)
            {
                self.return_type = filled;
            }
            // Every `return` is checked again with the type they have together, so each one
            // builds a value of that type.
            if !self.return_type.contains_error() {
                self.lowerer.diagnostics.truncate(reported);
                self.return_open = false;
                let ty = self.return_type.clone();
                body = check(self, Some(&ty));
            }
        }
        if self.body_returns {
            self.finish_returning_body(&mut body);
        }
        (self.return_type, self.return_open, self.body_returns) = outer;
        body
    }

    /// Gives a body that contains a `return` the type it returns.
    fn finish_returning_body(&mut self, body: &mut HirExpr) {
        let ty = self.return_type.clone();
        match &mut body.kind {
            HirExprKind::Block(block) | HirExprKind::AsyncBlock(block) => {
                if block_always_returns(block) || ty == Ty::Unit {
                } else if let Some(tail) = block.tail_expr.as_deref_mut() {
                    self.expect_assignable(&ty, &tail.ty, tail.span, "return value");
                    coerce_optional(tail, &ty);
                    block.ty = tail.ty.clone();
                } else {
                    self.lowerer.emit_error(
                        ErrorCode::E4006,
                        format!("The body must return a value of type '{ty}' on every path."),
                        block.span,
                        format!("missing return value of type '{ty}'"),
                    );
                }
                body.ty = ty;
            }
            _ => {
                self.expect_assignable(&ty, &body.ty, body.span, "return value");
                coerce_optional(body, &ty);
            }
        }
    }

    fn check_block(&mut self, block: &ast::Block, expect_ty: Option<&Ty>) -> HirBlock {
        self.push_scope();
        let was_dead = self.unreachable_bounds;
        let mut stmts = Vec::with_capacity(block.stmts.len());
        for stmt in &block.stmts {
            if let ast::Stmt::Let(l) = stmt
                && let Some(pattern) = &l.pattern
            {
                self.check_let_pattern(l, pattern, &mut stmts);
                continue;
            }
            stmts.push(self.check_stmt(stmt));
            self.unreachable_bounds |= matches!(stmt, ast::Stmt::Return(_));
        }
        let tail_expr = block
            .tail_expr
            .as_deref()
            .map(|e| Box::new(self.check_expr(e, expect_ty)));
        self.unreachable_bounds = was_dead;
        self.pop_scope();

        let ty = tail_expr.as_ref().map_or(Ty::Unit, |e| e.ty.clone());
        HirBlock {
            stmts,
            tail_expr,
            ty,
            span: block.span,
            ends_return: false,
        }
    }

    /// `let (a, (b, _)) = value`: binds the value to a hidden local, then each name of the
    /// pattern to the tuple element it names (`let a = tmp.0`, `let b = tmp.1.0`), so later
    /// passes see only ordinary `let`s. Only irrefutable patterns are accepted: tuples,
    /// bindings and `_`; a pattern that may not match (`Some(x)`, a literal, an enum variant)
    /// raises `E4012` and asks for a `match`. `let mut` makes every binding mutable.
    fn check_let_pattern(
        &mut self,
        l: &ast::LetStmt,
        pattern: &ast::Pattern,
        out: &mut Vec<HirStmt>,
    ) {
        let annotated = l.ty.as_ref().map(|t| self.lowerer.resolve_type(t));
        let mut value = self.check_expr(&l.value, annotated.as_ref());
        let ty = if let Some(ann) = annotated {
            self.expect_assignable(&ann, &value.ty, value.span, "variable initializer");
            coerce_optional(&mut value, &ann);
            ann
        } else {
            value.ty.clone()
        };
        let tmp = self.add_local(
            format!("__let{}", pattern.span.start),
            false,
            ty.clone(),
            pattern.span,
            BindingOrigin::Let {
                insert_mut_at: pattern.span.start,
            },
        );
        let checked = self.check_pattern(pattern, &ty);
        out.push(HirStmt::Let {
            local_id: tmp,
            value,
            span: l.span,
        });

        let mut refutable = None;
        let mut bindings = Vec::new();
        let source = HirExpr {
            kind: HirExprKind::Local(tmp),
            ty,
            span: pattern.span,
        };
        collect_let_bindings(&checked, source, &mut bindings, &mut refutable);
        if let Some(span) = refutable {
            self.lowerer.emit_error(
                ErrorCode::E4012,
                "This pattern may not match, so 'let' cannot use it; 'let' takes tuple, binding and '_' patterns. Use 'match' to handle the other cases.",
                span,
                "refutable pattern in 'let'",
            );
            return;
        }
        for (local_id, value) in bindings {
            // A destructured name is made mutable by `let mut (…)`, since `mut` is not part
            // of a pattern.
            let info = &mut self.locals[local_id.0];
            info.is_mut = l.is_mut;
            info.origin = BindingOrigin::Let {
                insert_mut_at: pattern.span.start,
            };
            let span = info.decl_span;
            out.push(HirStmt::Let {
                local_id,
                value,
                span,
            });
        }
    }

    fn list_shape(&self, expr: &HirExpr) -> Option<std::rc::Rc<ListShape>> {
        let Ty::List(elem) = &expr.ty else {
            return None;
        };
        match &expr.kind {
            HirExprKind::ListLit(items) => Some(std::rc::Rc::new(ListShape {
                len: items.len(),
                rows: if matches!(elem.as_ref(), Ty::List(_)) {
                    items.iter().map(|item| self.list_shape(item)).collect()
                } else {
                    Vec::new()
                },
            })),
            HirExprKind::Local(id) => self.list_shapes.get(id).cloned(),
            HirExprKind::Index { base, index } => {
                let row = usize::try_from(self.known_integer(index)?).ok()?;
                self.list_shape(base)?.rows.get(row)?.clone()
            }
            _ => None,
        }
    }

    fn known_integer(&self, expr: &HirExpr) -> Option<i64> {
        if let HirExprKind::Local(id) = &expr.kind {
            return self.integer_values.get(id).copied();
        }
        match eval_const_expr(expr, &|name, span| self.lowerer.const_value(name, span)) {
            Ok(ConstVal::Int(n)) => Some(n),
            _ => None,
        }
    }

    fn check_stmt(&mut self, stmt: &ast::Stmt) -> HirStmt {
        match stmt {
            ast::Stmt::Let(l) => {
                let annotated = l.ty.as_ref().map(|t| self.lowerer.resolve_type(t));
                let mut value = self.check_expr(&l.value, annotated.as_ref());
                let final_ty = if let Some(ann) = annotated {
                    self.expect_assignable(&ann, &value.ty, value.span, "variable initializer");
                    coerce_optional(&mut value, &ann);
                    ann
                } else {
                    value.ty.clone()
                };
                let local_id = self.add_local(
                    l.name.name.clone(),
                    l.is_mut,
                    final_ty,
                    l.span,
                    BindingOrigin::Let {
                        insert_mut_at: l.name.span.start,
                    },
                );
                if let HirExprKind::Local(source) = &value.kind
                    && self.locals[local_id.0].ty.contains_error()
                {
                    self.open_copies.push((local_id, *source));
                }
                if !l.is_mut {
                    if let Some(shape) = self.list_shape(&value) {
                        self.list_shapes.insert(local_id, shape);
                    }
                    if matches!(value.ty, Ty::I64 | Ty::Bool)
                        && let Some(i) = self.known_integer(&value)
                    {
                        self.integer_values.insert(local_id, i);
                    }
                }
                if let HirExprKind::Call {
                    callee: HirCallee::ImportedFunction { module, name, .. },
                    args,
                } = &value.kind
                    && module == avocet_ffi::FFI_BUILTIN_MODULE
                    && name == "callback"
                    && let Some(HirExprKind::IntLit(raw)) = args.get(1).map(|a| &a.kind)
                    && let Ok(index) = raw.parse()
                {
                    self.callback_user_data.insert(local_id, index);
                }
                HirStmt::Let {
                    local_id,
                    value,
                    span: l.span,
                }
            }
            ast::Stmt::Const(c) => {
                let expected_ty = self.lowerer.resolve_type(&c.ty);
                let mut value = self.check_expr(&c.value, Some(&expected_ty));
                self.expect_assignable(&expected_ty, &value.ty, value.span, "constant value");
                coerce_optional(&mut value, &expected_ty);
                self.validate_const_initializer(c.name.span, &value);
                if let Some(scope) = self.local_consts.last_mut() {
                    scope.insert(
                        c.name.name.clone(),
                        ConstSymbol {
                            ty: expected_ty.clone(),
                            decl_span: c.name.span,
                        },
                    );
                }
                HirStmt::Const(HirConst {
                    is_pub: c.is_pub,
                    name: c.name.name.clone(),
                    ty: expected_ty,
                    value,
                    span: c.span,
                })
            }
            ast::Stmt::Return(r) => {
                if !self.active_defaults.is_empty() {
                    self.lowerer.emit_error(
                        ErrorCode::E4003,
                        "'return' is not allowed in a default argument.",
                        r.span,
                        "return from a default argument",
                    );
                }
                let expected = self.return_type.clone();
                let value = match &r.value {
                    Some(expr) => {
                        let checked = self.check_expr(expr, Some(&expected));
                        self.learn_return(&checked.ty);
                        if expected == Ty::Unit && checked.ty != Ty::Unit {
                            self.lowerer.emit_error(
                                ErrorCode::E4001,
                                format!(
                                    "Cannot return a value of type '{}' from a function with no return type.",
                                    checked.ty
                                ),
                                checked.span,
                                "unexpected return value",
                            );
                        } else {
                            self.expect_assignable(
                                &expected,
                                &checked.ty,
                                checked.span,
                                "return statement",
                            );
                        }
                        let mut checked = checked;
                        coerce_optional(&mut checked, &expected);
                        Some(checked)
                    }
                    None => {
                        self.learn_return(&Ty::Unit);
                        if expected != Ty::Unit && !expected.is_error() {
                            self.lowerer.emit_error(
                                ErrorCode::E4001,
                                format!(
                                    "Expected return value of type '{expected}', found bare 'return'."
                                ),
                                r.span,
                                format!("expected expression of type '{expected}'"),
                            );
                        }
                        None
                    }
                };
                HirStmt::Return {
                    value,
                    span: r.span,
                }
            }
            ast::Stmt::Assert(a) => {
                let condition = self.check_expr(&a.condition, Some(&Ty::Bool));
                self.expect_assignable(
                    &Ty::Bool,
                    &condition.ty,
                    condition.span,
                    "assert condition",
                );
                let message = a.message.as_ref().map(|m| {
                    let checked = self.check_expr(m, Some(&Ty::Str));
                    self.expect_assignable(&Ty::Str, &checked.ty, checked.span, "assert message");
                    checked
                });
                HirStmt::Assert {
                    condition,
                    message,
                    span: a.span,
                }
            }
            ast::Stmt::While(w) => {
                let condition = self.check_expr(&w.condition, Some(&Ty::Bool));
                self.expect_assignable(&Ty::Bool, &condition.ty, condition.span, "while condition");
                let was_dead = self.unreachable_bounds;
                self.unreachable_bounds |= self.known_integer(&condition) == Some(0);
                let body = self.check_block(&w.body, None);
                self.unreachable_bounds = was_dead;
                HirStmt::While {
                    condition,
                    body,
                    span: w.span,
                }
            }
            ast::Stmt::For(f) => {
                let (plan, elem_ty) = if let ast::ExprKind::Range { start, end, step } =
                    &f.iterable.kind
                {
                    let start = self.check_expr(start, None);
                    let end = self.check_expr(end, Some(&start.ty));
                    self.expect_assignable(&start.ty, &end.ty, end.span, "range endpoint");
                    let step = step.as_ref().map(|step| {
                        let checked = self.check_expr(step, Some(&start.ty));
                        self.expect_assignable(&start.ty, &checked.ty, checked.span, "range step");
                        if !start.ty.is_int() {
                            self.lowerer.emit_error(
                                ErrorCode::E4001,
                                format!(
                                    "Range endpoints must have an integer type, found '{}'.",
                                    start.ty
                                ),
                                start.span,
                                "use an integer range",
                            );
                        }
                        if self.known_integer(&checked) == Some(0) {
                            self.lowerer.emit_error(
                                ErrorCode::E4001,
                                "Range step cannot be zero.",
                                checked.span,
                                "use a nonzero step",
                            );
                        }
                        checked
                    });
                    if !start.ty.is_int() {
                        self.lowerer.emit_error(
                            ErrorCode::E4001,
                            format!(
                                "Range endpoints must have an integer type, found '{}'.",
                                start.ty
                            ),
                            start.span,
                            "use an integer range",
                        );
                    }
                    let range = HirRange {
                        start: start.clone(),
                        end: end.clone(),
                        step,
                        ty: start.ty.clone(),
                        span: f.iterable.span,
                    };
                    (HirIterationPlan::range(range), start.ty)
                } else {
                    let iterable = self.check_expr(&f.iterable, None);
                    let elem_ty = match &iterable.ty {
                        Ty::List(inner) => inner.as_ref().clone(),
                        Ty::Map { key, value } => {
                            Ty::Tuple(vec![key.as_ref().clone(), value.as_ref().clone()])
                        }
                        Ty::Str => Ty::Str,
                        Ty::Error => Ty::Error,
                        other => {
                            self.lowerer.emit_error(
                                ErrorCode::E4001,
                                format!(
                                    "Cannot iterate over non-iterable type '{other}' in 'for' loop."
                                ),
                                iterable.span,
                                format!("expected list, map, or string, found '{other}'"),
                            );
                            Ty::Error
                        }
                    };
                    (
                        HirIterationPlan::expression(iterable, elem_ty.clone()),
                        elem_ty,
                    )
                };
                self.push_scope();
                let pattern = self.check_pattern(&f.pattern, &elem_ty);
                let body = self.check_block(&f.body, None);
                self.pop_scope();
                HirStmt::For {
                    pattern,
                    plan,
                    body,
                    span: f.span,
                }
            }
            ast::Stmt::Defer(d) => {
                let body = self.check_expr(&d.body, None);
                HirStmt::Defer { body, span: d.span }
            }
            ast::Stmt::Assign(a) => {
                self.assigned = Some(a.target.span);
                let target = self.check_expr(&a.target, None);
                self.assigned = None;
                let rhs_hint =
                    if matches!(a.op, ast::AssignOp::ShlAssign | ast::AssignOp::ShrAssign) {
                        None
                    } else {
                        Some(&target.ty)
                    };
                let mut value = self.check_expr(&a.value, rhs_hint);
                match a.op {
                    ast::AssignOp::Assign => {
                        self.expect_assignable(&target.ty, &value.ty, value.span, "assignment");
                        coerce_optional(&mut value, &target.ty);
                        // `let mut r = Ok(1)` then `r = Err("x")`: the binding learns its
                        // error type here, so it is released with the layout it holds.
                        if let HirExprKind::Local(id) = &target.kind {
                            let value_ty = value.ty.clone();
                            self.learn_local_ty(*id, &value_ty);
                            if let HirExprKind::Local(source) = &value.kind
                                && self.locals[id.0].ty.contains_error()
                            {
                                let target_ty = self.locals[id.0].ty.clone();
                                self.learn_local_ty(*source, &target_ty);
                                self.open_copies.push((*id, *source));
                            }
                        }
                    }
                    ast::AssignOp::AddAssign
                    | ast::AssignOp::SubAssign
                    | ast::AssignOp::MulAssign
                    | ast::AssignOp::DivAssign
                    | ast::AssignOp::ModAssign
                    | ast::AssignOp::BitAndAssign
                    | ast::AssignOp::BitXorAssign
                    | ast::AssignOp::BitOrAssign
                    | ast::AssignOp::ShlAssign
                    | ast::AssignOp::ShrAssign => {
                        let shift =
                            matches!(a.op, ast::AssignOp::ShlAssign | ast::AssignOp::ShrAssign);
                        let integer_op = matches!(
                            a.op,
                            ast::AssignOp::ModAssign
                                | ast::AssignOp::BitAndAssign
                                | ast::AssignOp::BitXorAssign
                                | ast::AssignOp::BitOrAssign
                                | ast::AssignOp::ShlAssign
                                | ast::AssignOp::ShrAssign
                        );
                        // `+` also joins strings, and `+` and `-` take durations.
                        let duration = target.ty == std_sys::duration_ty();
                        let other_operator = match a.op {
                            ast::AssignOp::AddAssign => target.ty == Ty::Str || duration,
                            ast::AssignOp::SubAssign => duration,
                            _ => false,
                        };
                        if !target.ty.is_error()
                            && !other_operator
                            && if integer_op {
                                !target.ty.is_int()
                            } else {
                                !target.ty.is_numeric()
                            }
                        {
                            self.lowerer.emit_error(
                                ErrorCode::E4001,
                                format!(
                                    "Compound assignment requires an {} target, found '{}'.",
                                    if integer_op { "integer" } else { "numeric" },
                                    target.ty
                                ),
                                target.span,
                                if integer_op {
                                    "expected integer type"
                                } else {
                                    "expected numeric type"
                                },
                            );
                        }
                        if shift {
                            if !value.ty.is_error() && !value.ty.is_int() {
                                self.lowerer.emit_error(
                                    ErrorCode::E4001,
                                    format!(
                                        "Shift count requires an integer, found '{}'.",
                                        value.ty
                                    ),
                                    value.span,
                                    "expected integer shift count",
                                );
                            }
                        } else {
                            self.expect_assignable(
                                &target.ty,
                                &value.ty,
                                value.span,
                                "compound assignment",
                            );
                        }
                    }
                }
                HirStmt::Assign {
                    target,
                    op: a.op,
                    value,
                    span: a.span,
                }
            }
            ast::Stmt::Expr(e) => HirStmt::Expr(self.check_expr(e, None)),
        }
    }

    /// An integer literal (`raw` may start with `-`) of the expected integer type, or `i64`. A
    /// value outside that type's range is `E4001`.
    fn int_literal(&mut self, raw: String, expect_ty: Option<&Ty>, span: ByteSpan) -> HirExpr {
        let ty = match expect_ty {
            Some(t) if t.is_int() => t.clone(),
            _ => Ty::I64,
        };
        self.check_int_literal_range(&raw, &ty, span);
        HirExpr {
            kind: HirExprKind::IntLit(raw),
            ty,
            span,
        }
    }

    /// An integer literal, in an expression or a pattern, must fit its type.
    fn check_int_literal_range(&mut self, raw: &str, ty: &Ty, span: ByteSpan) {
        if let Some((lo, hi)) = ty.int_range()
            && !crate::ty::int_literal_value(raw).is_some_and(|v| (lo..=hi).contains(&v))
        {
            self.lowerer.emit_error(
                ErrorCode::E4001,
                format!("Integer literal '{raw}' does not fit in '{ty}' ({lo}..={hi})."),
                span,
                format!("out of range for '{ty}'"),
            );
        }
    }

    fn check_expr(&mut self, expr: &ast::Expr, expect_ty: Option<&Ty>) -> HirExpr {
        let checked = self.check_expr_kind(expr, expect_ty);
        let builds_value = match &checked.kind {
            HirExprKind::StructLit { .. } | HirExprKind::EnumVariant { .. } => true,
            HirExprKind::Call {
                callee: HirCallee::Dynamic(callee),
                ..
            } => matches!(callee.kind, HirExprKind::EnumVariant { .. }),
            _ => false,
        };
        if builds_value && matches!(&checked.ty, Ty::Named { args, .. } if !args.is_empty()) {
            self.lowerer.type_uses.push(TypeUse {
                ty: checked.ty.clone(),
                span: checked.span,
                is_value: true,
            });
        }
        // Reported here: a method that calls the function expands before its type is compared.
        if let (Some(Ty::Fn { params: passed, .. }), Ty::Fn { params, .. }) =
            (expect_ty, &checked.ty)
            && params
                .iter()
                .zip(passed)
                .any(|(p, value)| matches!(p, Ty::Mut(_)) && !matches!(value, Ty::Mut(_)))
        {
            let message = format!(
                "Function value of type '{}' has a 'mut' parameter, but it is called with a value.",
                checked.ty
            );
            let label = "expected a function without a 'mut' parameter here";
            self.lowerer
                .emit_error(ErrorCode::E4001, message, checked.span, label);
            return HirExpr {
                kind: HirExprKind::Error,
                ty: Ty::Error,
                span: checked.span,
            };
        }
        checked
    }

    fn check_expr_kind(&mut self, expr: &ast::Expr, expect_ty: Option<&Ty>) -> HirExpr {
        let expect_ty = expect_ty.map(|ty| slot_payload(expr, ty));
        match &expr.kind {
            ast::ExprKind::IntLit(s) => self.int_literal(s.clone(), expect_ty, expr.span),
            ast::ExprKind::FloatLit(s) => {
                let ty = match expect_ty {
                    Some(t) if t.is_float() => t.clone(),
                    _ => Ty::F64,
                };
                HirExpr {
                    kind: HirExprKind::FloatLit(s.clone()),
                    ty,
                    span: expr.span,
                }
            }
            ast::ExprKind::StringLit(s) => HirExpr {
                kind: HirExprKind::StringLit(s.clone()),
                ty: Ty::Str,
                span: expr.span,
            },
            ast::ExprKind::StringInterp(parts) => {
                let mut lowered = Vec::with_capacity(parts.len());
                for part in parts {
                    match part {
                        ast::StringPart::Literal(lit) => {
                            lowered.push(HirStringPart::Literal(lit.clone()));
                        }
                        ast::StringPart::Expr {
                            expr: inner,
                            format_spec,
                            span: pspan,
                        } => {
                            let checked = self.check_expr(inner, None);
                            let checked =
                                self.check_printable_value(checked, "string interpolation");
                            // `{x:.2}` becomes `{x.__fmt(".2")}` (Week 49 formatting).
                            let checked = match format_spec {
                                Some(spec) => self.lower_format_spec(checked, spec, *pspan),
                                None if checked.ty == Ty::U64 => Self::u64_to_string(checked),
                                None => checked,
                            };
                            lowered.push(HirStringPart::Expr {
                                expr: Box::new(checked),
                                format_spec: None,
                                span: *pspan,
                            });
                        }
                    }
                }
                HirExpr {
                    kind: HirExprKind::StringInterp(lowered),
                    ty: Ty::Str,
                    span: expr.span,
                }
            }
            ast::ExprKind::BoolLit(b) => HirExpr {
                kind: HirExprKind::BoolLit(*b),
                ty: Ty::Bool,
                span: expr.span,
            },
            ast::ExprKind::NoneLit => {
                let ty = match expect_ty {
                    Some(Ty::Optional(inner)) => Ty::Optional(inner.clone()),
                    _ => Ty::Optional(Box::new(Ty::Error)),
                };
                HirExpr {
                    kind: HirExprKind::NoneLit,
                    ty,
                    span: expr.span,
                }
            }
            ast::ExprKind::Ident(id) => {
                let mut value = self.check_ident(id);
                if let (HirExprKind::Local(local), Some(expected)) = (&value.kind, expect_ty)
                    && self.learn_local_ty(*local, expected)
                {
                    value.ty = self.locals[local.0].ty.clone();
                }
                value
            }
            ast::ExprKind::ListLit(elems) => {
                // A wildcard element hint (`[_]` while a generic `T` is still unbound) is no
                // expectation: the literal's own elements decide its type.
                let elem_expect = match expect_ty {
                    Some(Ty::List(inner)) if !inner.is_error() => Some(inner.as_ref()),
                    _ => None,
                };
                // A partial hint (`[Node<_>]` while an enclosing call's `M` is open) guides the
                // elements without fixing their type; the first complete element type does
                // (GEN-4).
                let partial_hint = elem_expect.filter(|t| t.contains_error()).cloned();
                let mut lowered = Vec::with_capacity(elems.len());
                let mut inferred_elem: Option<Ty> =
                    elem_expect.filter(|t| !t.contains_error()).cloned();
                // Elements that failed under the partial hint, with the diagnostics they added:
                // they are checked again once a sibling decides the element type.
                let mut retry: Vec<(usize, std::ops::Range<usize>)> = Vec::new();
                for e in elems {
                    let before = self.lowerer.diagnostics.len();
                    let hint = inferred_elem.clone().or_else(|| partial_hint.clone());
                    let mut checked = self.check_expr(e, hint.as_ref());
                    if inferred_elem.is_none()
                        && checked.ty.contains_error()
                        && self.lowerer.diagnostics.len() > before
                    {
                        retry.push((lowered.len(), before..self.lowerer.diagnostics.len()));
                        lowered.push(checked);
                        continue;
                    }
                    if let Some(expected_elem) = &inferred_elem {
                        self.expect_assignable(
                            expected_elem,
                            &checked.ty,
                            checked.span,
                            "list element",
                        );
                        coerce_optional(&mut checked, expected_elem);
                    } else if !checked.ty.contains_error()
                        || !checked.ty.is_error() && partial_hint.is_none()
                    {
                        inferred_elem = Some(checked.ty.clone());
                    }
                    lowered.push(checked);
                }
                if let Some(elem_ty) = inferred_elem.clone().filter(|t| !t.contains_error())
                    && !retry.is_empty()
                {
                    for (_, range) in retry.iter().rev() {
                        self.lowerer.diagnostics.drain(range.clone());
                    }
                    for (index, _) in retry {
                        let mut checked = self.check_expr(&elems[index], Some(&elem_ty));
                        self.expect_assignable(&elem_ty, &checked.ty, checked.span, "list element");
                        coerce_optional(&mut checked, &elem_ty);
                        lowered[index] = checked;
                    }
                }
                let ty = Ty::List(Box::new(
                    inferred_elem.or(partial_hint).unwrap_or(Ty::Error),
                ));
                HirExpr {
                    kind: HirExprKind::ListLit(lowered),
                    ty,
                    span: expr.span,
                }
            }
            ast::ExprKind::MapLit(entries) => {
                let (key_expect, val_expect) = match expect_ty {
                    Some(Ty::Map { key, value }) => (
                        Some(key.as_ref()).filter(|k| !k.is_error()),
                        Some(value.as_ref()).filter(|v| !v.is_error()),
                    ),
                    _ => (None, None),
                };
                let mut lowered = Vec::with_capacity(entries.len());
                let mut inferred_key: Option<Ty> = key_expect.cloned();
                let mut inferred_val: Option<Ty> = val_expect.cloned();
                for entry in entries {
                    let k = self.check_expr(&entry.key, inferred_key.as_ref());
                    if let Some(exp_k) = &inferred_key {
                        self.expect_assignable(exp_k, &k.ty, k.span, "map key");
                    } else if !k.ty.is_error() {
                        inferred_key = Some(k.ty.clone());
                    }
                    let mut v = self.check_expr(&entry.value, inferred_val.as_ref());
                    if let Some(exp_v) = &inferred_val {
                        self.expect_assignable(exp_v, &v.ty, v.span, "map value");
                        coerce_optional(&mut v, exp_v);
                    } else if !v.ty.is_error() {
                        inferred_val = Some(v.ty.clone());
                    }
                    lowered.push(HirMapEntry {
                        key: k,
                        value: v,
                        span: entry.span,
                    });
                }
                let ty = Ty::Map {
                    key: Box::new(inferred_key.unwrap_or(Ty::Error)),
                    value: Box::new(inferred_val.unwrap_or(Ty::Error)),
                };
                HirExpr {
                    kind: HirExprKind::MapLit(lowered),
                    ty,
                    span: expr.span,
                }
            }
            ast::ExprKind::TupleLit(elems) => {
                let mut lowered = Vec::with_capacity(elems.len());
                let mut tys = Vec::with_capacity(elems.len());
                for (i, e) in elems.iter().enumerate() {
                    let elem_expect = match expect_ty {
                        Some(Ty::Tuple(ts)) => ts.get(i),
                        _ => None,
                    };
                    let mut checked = self.check_expr(e, elem_expect);
                    if let Some(expected) = elem_expect
                        && expected.is_assignable_from(&checked.ty)
                    {
                        coerce_optional(&mut checked, expected);
                    }
                    tys.push(checked.ty.clone());
                    lowered.push(checked);
                }
                let ty = if tys.is_empty() {
                    Ty::Unit
                } else {
                    Ty::Tuple(tys)
                };
                HirExpr {
                    kind: HirExprKind::TupleLit(lowered),
                    ty,
                    span: expr.span,
                }
            }
            ast::ExprKind::StructLit {
                path,
                generic_args,
                fields,
            } => self.check_struct_lit(path, generic_args, fields, expect_ty, expr.span),
            ast::ExprKind::Lambda { params, body } => {
                self.check_lambda(params, body, expect_ty, expr.span)
            }
            ast::ExprKind::Match { scrutinee, arms } => {
                self.check_match(scrutinee, arms, expect_ty, expr.span)
            }
            ast::ExprKind::Unary { op, operand } => match op {
                ast::UnaryOp::Not => {
                    let inner = self.check_expr(operand, Some(&Ty::Bool));
                    self.expect_assignable(&Ty::Bool, &inner.ty, inner.span, "'not' operand");
                    HirExpr {
                        kind: HirExprKind::Unary {
                            op: *op,
                            operand: Box::new(inner),
                        },
                        ty: Ty::Bool,
                        span: expr.span,
                    }
                }
                // `-9223372036854775808` is one literal: its magnitude alone does not fit `i64`.
                ast::UnaryOp::Neg if matches!(&operand.kind, ast::ExprKind::IntLit(s) if !s.starts_with('-')) =>
                {
                    let ast::ExprKind::IntLit(s) = &operand.kind else {
                        unreachable!("guarded by the match arm");
                    };
                    self.int_literal(format!("-{s}"), expect_ty, expr.span)
                }
                ast::UnaryOp::Neg => {
                    let inner = self.check_expr(operand, expect_ty);
                    if !inner.ty.is_error() && !inner.ty.is_numeric() {
                        self.lowerer.emit_error(
                            ErrorCode::E4001,
                            format!(
                                "Unary negation '-' requires a numeric operand, found '{}'.",
                                inner.ty
                            ),
                            inner.span,
                            "expected numeric operand",
                        );
                    }
                    let ty = inner.ty.clone();
                    HirExpr {
                        kind: HirExprKind::Unary {
                            op: *op,
                            operand: Box::new(inner),
                        },
                        ty,
                        span: expr.span,
                    }
                }
                ast::UnaryOp::BitNot => {
                    let inner = self.check_expr(operand, expect_ty);
                    if !inner.ty.is_error() && !inner.ty.is_int() {
                        self.lowerer.emit_error(
                            ErrorCode::E4001,
                            format!("Unary bitwise complement '~' requires an integer operand, found '{}'.", inner.ty),
                            inner.span,
                            "expected integer type",
                        );
                    }
                    let ty = inner.ty.clone();
                    let complement = HirExpr {
                        kind: HirExprKind::Unary {
                            op: *op,
                            operand: Box::new(inner),
                        },
                        ty: ty.clone(),
                        span: expr.span,
                    };
                    let width = match &ty {
                        Ty::U8 => Some(8),
                        Ty::U16 => Some(16),
                        Ty::U32 => Some(32),
                        _ => None,
                    };
                    if let Some(width) = width {
                        let mask = (1_i64 << width) - 1;
                        HirExpr {
                            kind: HirExprKind::Binary {
                                op: ast::BinaryOp::BitAnd,
                                left: Box::new(complement),
                                right: Box::new(HirExpr {
                                    kind: HirExprKind::IntLit(mask.to_string()),
                                    ty: ty.clone(),
                                    span: expr.span,
                                }),
                            },
                            ty,
                            span: expr.span,
                        }
                    } else {
                        complement
                    }
                }
                ast::UnaryOp::Await => {
                    if self.async_depth == 0 {
                        self.lowerer.emit_error(
                            ErrorCode::E4018,
                            "'await' is only allowed inside an 'async fn', an 'async { }' block or a 'test' block.",
                            expr.span,
                            "await outside async code",
                        );
                    }
                    self.awaited_call = Some(match &operand.kind {
                        ast::ExprKind::Try(inner) => inner.span,
                        _ => operand.span,
                    });
                    // `await expr?` applies `await` first (unwrapping `TaskHandle<Result<T, E>>` ->
                    // `Result<T, E>`) and then propagates `?` on the awaited result!
                    if let ast::ExprKind::Try(inner_try) = &operand.kind {
                        let inner = self.check_expr(inner_try, None);
                        let awaited_ty = match &inner.ty {
                            Ty::Named { name, args } if name == "TaskHandle" && args.len() == 1 => {
                                args[0].clone()
                            }
                            other => other.clone(),
                        };
                        let awaited = HirExpr {
                            kind: HirExprKind::Unary {
                                op: *op,
                                operand: Box::new(inner),
                            },
                            ty: awaited_ty,
                            span: expr.span,
                        };
                        return self.check_try_checked(awaited, expr.span);
                    }
                    let inner = self.check_expr(operand, expect_ty);
                    let ty = match &inner.ty {
                        Ty::Named { name, args } if name == "TaskHandle" && args.len() == 1 => {
                            args[0].clone()
                        }
                        other => other.clone(),
                    };
                    HirExpr {
                        kind: HirExprKind::Unary {
                            op: *op,
                            operand: Box::new(inner),
                        },
                        ty,
                        span: expr.span,
                    }
                }
            },
            ast::ExprKind::Binary { op, left, right } => {
                self.check_binary(*op, left, right, expect_ty, expr.span)
            }
            ast::ExprKind::Call {
                callee,
                generic_args,
                args,
            } => self.check_awaited_call(callee, generic_args, args, expect_ty, expr.span),
            ast::ExprKind::Instantiate { base, generic_args } => {
                self.check_instantiate(base, generic_args, expr.span)
            }
            ast::ExprKind::NamedArg { name, value } => {
                self.lowerer.emit_error(
                    ErrorCode::E4003,
                    format!(
                        "Named argument '{}' is not accepted here; only 'ffi.callback(f, user_data: N)' takes a named argument.",
                        name.name
                    ),
                    name.span,
                    "pass the argument by position",
                );
                self.check_expr(value, expect_ty)
            }
            ast::ExprKind::Field { base, field } => {
                self.check_field_access(base, field, expect_ty, expr.span)
            }
            ast::ExprKind::Index { base, index } => {
                let checked_base = self.check_expr(base, None);
                let (index_expect, elem_ty) = match &checked_base.ty {
                    Ty::List(inner) => (Some(Ty::I64), inner.as_ref().clone()),
                    Ty::Map { key, value } => (Some(key.as_ref().clone()), value.as_ref().clone()),
                    Ty::Error => (Some(Ty::I64), Ty::Error),
                    other => {
                        let hint = if matches!(other, Ty::Tuple(_)) {
                            "tuples use numeric field access such as '.0'"
                        } else {
                            "indexing is supported for lists and maps"
                        };
                        self.lowerer.emit_error(
                            ErrorCode::E4008,
                            format!("Cannot index a value of type '{other}'."),
                            expr.span,
                            hint,
                        );
                        (Some(Ty::I64), Ty::Error)
                    }
                };
                let checked_index = self.check_expr(index, index_expect.as_ref());
                if let Some(exp_idx) = &index_expect {
                    self.expect_assignable(exp_idx, &checked_index.ty, checked_index.span, "index");
                }
                if !self.unreachable_bounds
                    && matches!(checked_base.ty, Ty::List(_))
                    && checked_index.ty == Ty::I64
                {
                    let len = self.list_shape(&checked_base).map(|shape| shape.len);
                    let i = self.known_integer(&checked_index);
                    if len == Some(0)
                        || i.is_some_and(|n| n < 0 || len.is_some_and(|l| n as u64 >= l as u64))
                    {
                        let mut message = String::from("index_out_of_bounds");
                        if let Some(i) = i {
                            message.push_str(&format!(" index={i}"));
                        }
                        if let Some(len) = len {
                            message.push_str(&format!(" len={len}"));
                        }
                        let site = self
                            .lowerer
                            .source
                            .index_bracket(base.span, index.span)
                            .unwrap_or(index.span);
                        self.lowerer.emit_error(
                            ErrorCode::E3023,
                            message,
                            site,
                            "list index out of bounds",
                        );
                    }
                }
                HirExpr {
                    kind: HirExprKind::Index {
                        base: Box::new(checked_base),
                        index: Box::new(checked_index),
                    },
                    ty: elem_ty,
                    span: expr.span,
                }
            }
            ast::ExprKind::Try(inner) => {
                // RFC-0004 §3: `let m: f32 = np.mean(a)?` picks the Python result conversion.
                let hint = expect_ty
                    .filter(|_| self.is_contextual_py_expr(inner))
                    .map(|t| Ty::Result {
                        ok: Box::new(t.clone()),
                        err: Box::new(py::py_error_ty()),
                    });
                let checked = self.check_expr(inner, hint.as_ref());
                self.check_try_checked(checked, expr.span)
            }
            ast::ExprKind::Old { inner, raw_text } => {
                // Only a postcondition has entry values to refer to.
                if self.ensures_result.is_none() {
                    self.lowerer.emit_error(
                        ErrorCode::E1027,
                        "'old(...)' is only allowed in an 'ensures' clause.",
                        expr.span,
                        "bind the value to a local before it changes",
                    );
                }
                if self.clause_parts.is_some() {
                    return self.old_as_parameter(inner, raw_text, expect_ty, expr.span);
                }
                let checked = self.check_expr(inner, expect_ty);
                let ty = checked.ty.clone();
                HirExpr {
                    kind: HirExprKind::Old {
                        inner: Box::new(checked),
                        raw_text: raw_text.clone(),
                    },
                    ty,
                    span: expr.span,
                }
            }
            ast::ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let cond = self.check_expr(condition, Some(&Ty::Bool));
                self.expect_assignable(&Ty::Bool, &cond.ty, cond.span, "'if' condition");
                let was_dead = self.unreachable_bounds;
                let truth = self.known_integer(&cond);
                self.unreachable_bounds |= truth == Some(0);
                let mut then_hir = self.check_block(then_branch, expect_ty);
                // Each branch fills a `T?` slot on its own, so `none` in one branch does not
                // depend on the depth of the other.
                if let Some(slot @ Ty::Optional(_)) = expect_ty
                    && then_hir.tail_expr.is_some()
                    && !slot.agrees_with(&then_hir.ty)
                    && slot.is_assignable_from(&then_hir.ty)
                    && !slot.contains_error()
                    && self.compared != Some(expr.span)
                {
                    refine_block_ty(&mut then_hir, slot);
                }
                self.unreachable_bounds = was_dead || truth == Some(1);
                let else_hir = else_branch.as_ref().map(|eb| match eb {
                    ast::ElseBranch::Block(b) => {
                        let blk = self.check_block(b, Some(&then_hir.ty));
                        let ty = blk.ty.clone();
                        let span = blk.span;
                        Box::new(HirExpr {
                            kind: HirExprKind::Block(blk),
                            ty,
                            span,
                        })
                    }
                    ast::ElseBranch::If(e) => Box::new(self.check_expr(e, Some(&then_hir.ty))),
                });

                self.unreachable_bounds = was_dead;
                let ty = if let Some(el) = &else_hir {
                    if then_hir.ty == Ty::Unit || el.ty == Ty::Unit {
                        Ty::Unit
                    } else if let Some(unified) = unify_branch_types(&then_hir.ty, &el.ty) {
                        unified
                    } else {
                        // The block's type comes from its tail expression. A cast patch
                        // must edit that expression and keep the branch body intact.
                        let span = match &el.kind {
                            HirExprKind::Block(block) => {
                                block.tail_expr.as_ref().map_or(el.span, |tail| tail.span)
                            }
                            _ => el.span,
                        };
                        self.expect_assignable(&then_hir.ty, &el.ty, span, "'if'/'else' branch");
                        then_hir.ty.clone()
                    }
                } else {
                    Ty::Unit
                };
                let mut else_hir = else_hir;
                if else_hir.is_some() {
                    refine_block_ty(&mut then_hir, &ty);
                }
                if let Some(el) = else_hir.as_deref_mut() {
                    refine_branch_ty(el, &ty);
                }
                if let Some(el) = else_hir.as_deref() {
                    if let Some(tail) = &then_hir.tail_expr {
                        self.learn_branch_locals(tail, &ty);
                    }
                    self.learn_branch_locals(el, &ty);
                }

                HirExpr {
                    kind: HirExprKind::If {
                        condition: Box::new(cond),
                        then_branch: then_hir,
                        else_branch: else_hir,
                    },
                    ty,
                    span: expr.span,
                }
            }
            ast::ExprKind::Block(b) => {
                if b.stmts.is_empty()
                    && b.tail_expr.is_none()
                    && let Some(map_ty @ Ty::Map { .. }) = expect_ty
                {
                    return HirExpr {
                        kind: HirExprKind::MapLit(Vec::new()),
                        ty: map_ty.clone(),
                        span: expr.span,
                    };
                }
                let blk = self.check_block(b, expect_ty);
                let ty = blk.ty.clone();
                HirExpr {
                    kind: HirExprKind::Block(blk),
                    ty,
                    span: expr.span,
                }
            }
            ast::ExprKind::AsyncBlock(b) => {
                self.async_depth += 1;
                let body = self.check_returning_body(expect_ty, |this, expected| {
                    let block = this.check_block(b, expected);
                    let ty = block.ty.clone();
                    HirExpr {
                        kind: HirExprKind::AsyncBlock(block),
                        ty,
                        span: expr.span,
                    }
                });
                self.async_depth -= 1;
                body
            }
            // RFC-0004 `ffi { ... }`: typed like an ordinary block; foreign calls inside carry
            // `c:` / `py:` module paths that the MIR pinning and FFI safety passes key on.
            ast::ExprKind::FfiBlock(b) => {
                let blk = self.check_block(b, expect_ty);
                let ty = blk.ty.clone();
                HirExpr {
                    kind: HirExprKind::Block(blk),
                    ty,
                    span: expr.span,
                }
            }
            ast::ExprKind::Return(value) => {
                self.check_return_expr(value.as_deref(), expr.span, expect_ty)
            }
            ast::ExprKind::Range { .. } => {
                self.lowerer.emit_error(
                    ErrorCode::E4001,
                    "A Range can only be used directly as a 'for' loop source.",
                    expr.span,
                    "use 'for item in start..end { ... }'",
                );
                HirExpr {
                    kind: HirExprKind::Error,
                    ty: Ty::Error,
                    span: expr.span,
                }
            }
            ast::ExprKind::Error => HirExpr {
                kind: HirExprKind::Error,
                ty: Ty::Error,
                span: expr.span,
            },
        }
    }

    fn check_ident(&mut self, id: &ast::Ident) -> HirExpr {
        if let Some(local) = self.lookup_local(&id.name).cloned() {
            self.lowerer
                .record_definition(id.span, None, local.decl_span);
            if let Some(parts) = &mut self.clause_parts {
                parts.read(local.id);
            }
            return HirExpr {
                kind: HirExprKind::Local(local.id),
                ty: local.ty,
                span: id.span,
            };
        }
        if let Some(c) = self.lookup_local_const(&id.name).cloned() {
            self.lowerer.record_definition(id.span, None, c.decl_span);
            return self.const_ref(id.name.clone(), c.decl_span, c.ty, id.span);
        }
        if id.name == "result"
            && let Some(ty) = &self.ensures_result
        {
            if self.clause_parts.is_some() {
                return self.result_as_parameter(ty.clone(), id.span);
            }
            return HirExpr {
                kind: HirExprKind::ResultRef,
                ty: ty.clone(),
                span: id.span,
            };
        }
        if let Some(c) = self.lowerer.const_map.get(&id.name).cloned() {
            self.lowerer.record_definition(id.span, None, c.decl_span);
            self.lowerer
                .record_api_use(id.span, None, &ApiKey::Const(id.name.clone()));
            return self.const_ref(id.name.clone(), c.decl_span, c.ty, id.span);
        }
        if let Some(&fn_id) = self.lowerer.fn_map.get(&id.name) {
            let sig = &self.lowerer.fn_sigs[fn_id.0];
            let fn_ty = sig.value_ty();
            let decl_span = sig.span;
            if sig.is_async {
                self.report_async_value(&id.name, id.span);
            }
            self.lowerer.record_definition(id.span, None, decl_span);
            self.lowerer
                .record_api_use(id.span, None, &ApiKey::Fn(id.name.clone()));
            return HirExpr {
                kind: HirExprKind::FnRef(fn_id),
                ty: fn_ty,
                span: id.span,
            };
        }
        // The `use` of an unresolved module was reported already.
        if !self.lowerer.unresolved_imports.contains(&id.name) {
            self.lowerer.emit_error(
                ErrorCode::E4002,
                format!("Undefined symbol '{}'.", id.name),
                id.span,
                format!("'{}' is not defined in this scope", id.name),
            );
        }
        HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::Error,
            span: id.span,
        }
    }

    fn check_field_access(
        &mut self,
        base: &ast::Expr,
        field: &ast::Ident,
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HirExpr {
        if let Some(function) = self.std_function_value(base, field, expect_ty, span) {
            return function;
        }

        // Case A: Imported module enum variant access (`alias.Enum.Variant`)
        if let ast::ExprKind::Field {
            base: mod_expr,
            field: enum_ident,
        } = &base.kind
            && let ast::ExprKind::Ident(mod_alias) = &mod_expr.kind
            && self.lookup_local(&mod_alias.name).is_none()
            && let Some((mod_path, _)) = self.lowerer.import_aliases.get(&mod_alias.name).cloned()
            && let Some(export) = self.lowerer.registry.and_then(|r| r.get(&mod_path))
        {
            self.lowerer
                .record_definition(mod_alias.span, Some(&mod_path), ByteSpan::default());
            if let Some((is_pub, he)) = export.enums.get(&enum_ident.name).cloned() {
                if !is_pub {
                    self.lowerer.emit_error(
                        ErrorCode::E4011,
                        format!(
                            "Enum '{}' from module '{}' is private; mark it 'pub enum' to access it here.",
                            enum_ident.name, mod_path
                        ),
                        enum_ident.span,
                        "private enum cannot be accessed outside its module",
                    );
                } else {
                    self.lowerer
                        .record_definition(enum_ident.span, Some(&mod_path), he.span);
                    self.lowerer.record_api_use(
                        mod_alias.span.merge(enum_ident.span),
                        Some(&mod_path),
                        &ApiKey::Type(enum_ident.name.clone()),
                    );
                }
                let Some(variant) = he.variants.iter().find(|v| v.name == field.name) else {
                    self.lowerer.emit_error(
                        ErrorCode::E4008,
                        format!(
                            "Unknown variant '{}' on enum '{}.{}'.",
                            field.name, mod_path, he.name
                        ),
                        field.span,
                        format!("no variant '{}' on enum '{}'", field.name, he.name),
                    );
                    return HirExpr {
                        kind: HirExprKind::Error,
                        ty: Ty::Error,
                        span,
                    };
                };
                if is_pub {
                    self.lowerer
                        .record_definition(field.span, Some(&mod_path), variant.span);
                }
                let enum_name = format!("{mod_path}.{}", he.name);
                let ty = match &variant.kind {
                    HirEnumVariantKind::Unit => self.enum_instance(&enum_name, expect_ty, false).0,
                    HirEnumVariantKind::Tuple(params) => {
                        let (enum_ty, subst) = self.enum_instance(&enum_name, None, true);
                        Ty::Fn {
                            params: params.iter().map(|p| p.substitute(&subst)).collect(),
                            ret: Box::new(enum_ty),
                        }
                    }
                    HirEnumVariantKind::Struct(_) => {
                        self.lowerer.emit_error(
                            ErrorCode::E4001,
                            format!(
                                "Struct variant '{}.{}.{}' must be constructed with '{{ ... }}'.",
                                mod_path, he.name, variant.name
                            ),
                            span,
                            "expected struct literal fields '{ ... }'",
                        );
                        self.enum_instance(&enum_name, expect_ty, false).0
                    }
                };
                return HirExpr {
                    kind: HirExprKind::EnumVariant {
                        enum_id: he.id,
                        variant: variant.name.clone(),
                    },
                    ty,
                    span,
                };
            }
        }

        // Case B: Imported module member access (`alias.const_name` / `alias.fn_name`)
        if let ast::ExprKind::Ident(base_id) = &base.kind
            && self.lookup_local(&base_id.name).is_none()
            && let Some((mod_path, _)) = self.lowerer.import_aliases.get(&base_id.name).cloned()
        {
            if let Some(e) = self.try_check_foreign_member(&mod_path, field, span) {
                return e;
            }
            if let Some(e) = self.try_check_py_member(&mod_path, field, expect_ty, span) {
                return e;
            }
            if let Some(export) = self.lowerer.registry.and_then(|r| r.get(&mod_path)) {
                self.lowerer
                    .record_definition(base_id.span, Some(&mod_path), ByteSpan::default());
                if let Some(exported) = export.consts.get(&field.name) {
                    let (ty, decl_span) = (exported.ty.clone(), exported.span);
                    if !exported.is_pub {
                        self.lowerer.emit_error(
                            ErrorCode::E4011,
                            format!(
                                "Constant '{}' from module '{}' is private; mark it 'pub const' to access it here.",
                                field.name, mod_path
                            ),
                            field.span,
                            "private constant cannot be accessed outside its module",
                        );
                    } else {
                        self.lowerer
                            .record_definition(field.span, Some(&mod_path), decl_span);
                        self.lowerer.record_api_use(
                            base_id.span.merge(field.span),
                            Some(&mod_path),
                            &ApiKey::Const(field.name.clone()),
                        );
                    }
                    return self.const_ref(
                        format!("{mod_path}.{}", field.name),
                        decl_span,
                        ty,
                        span,
                    );
                }
                if let Some((is_pub, sig)) = export.functions.get(&field.name).cloned() {
                    if !is_pub {
                        self.lowerer.emit_error(
                            ErrorCode::E4011,
                            format!(
                                "Function '{}' from module '{}' is private; mark it 'pub fn' to access it here.",
                                field.name, mod_path
                            ),
                            field.span,
                            "private function cannot be accessed outside its module",
                        );
                    } else {
                        self.lowerer
                            .record_definition(field.span, Some(&mod_path), sig.span);
                        self.lowerer.record_api_use(
                            base_id.span.merge(field.span),
                            Some(&mod_path),
                            &ApiKey::Fn(field.name.clone()),
                        );
                    }
                    let fn_ty = sig.value_ty();
                    return HirExpr {
                        kind: HirExprKind::ConstRef {
                            name: format!("{mod_path}.{}", field.name),
                            decl_span: sig.span,
                        },
                        ty: fn_ty,
                        span,
                    };
                }
                self.lowerer.emit_error(
                    ErrorCode::E4002,
                    format!("Undefined symbol '{}' in module '{mod_path}'.", field.name),
                    field.span,
                    format!("module '{mod_path}' has no symbol '{}'", field.name),
                );
                return HirExpr {
                    kind: HirExprKind::Error,
                    ty: Ty::Error,
                    span,
                };
            }
            // Single-file external module reference (e.g. `std.fs`)
            return HirExpr {
                kind: HirExprKind::Error,
                ty: Ty::Error,
                span,
            };
        }

        // Case C: Local enum variant access (`Unit.Kelvin`, `ConfigError.NotFound(path)`)
        if let ast::ExprKind::Ident(base_id) = &base.kind
            && self.lookup_local(&base_id.name).is_none()
            && let Some(&enum_id) = self.lowerer.enum_map.get(&base_id.name)
        {
            let emeta = self.lowerer.enums[enum_id.0].clone();
            self.lowerer
                .record_definition(base_id.span, None, emeta.span);
            self.lowerer
                .record_api_use(base_id.span, None, &ApiKey::Type(base_id.name.clone()));
            let Some(variant) = emeta.variants.iter().find(|v| v.name == field.name) else {
                self.lowerer.emit_error(
                    ErrorCode::E4008,
                    format!("Unknown variant '{}' on enum '{}'.", field.name, emeta.name),
                    field.span,
                    format!("no variant '{}' on enum '{}'", field.name, emeta.name),
                );
                return HirExpr {
                    kind: HirExprKind::Error,
                    ty: Ty::Error,
                    span,
                };
            };
            self.lowerer
                .record_definition(field.span, None, variant.span);
            let (enum_ty, _) = self.enum_instance(&emeta.name, expect_ty, false);
            let ty = match &variant.kind {
                EnumVariantMetaKind::Unit => {
                    // `Node.Empty` with nothing that binds `M`.
                    if let Ty::Named { args, .. } = &enum_ty
                        && args.iter().any(Ty::is_error)
                    {
                        let generics = self.enum_generic_params(&emeta.name);
                        let bound: HashMap<String, Ty> = generics
                            .iter()
                            .cloned()
                            .zip(args.iter().cloned())
                            .filter(|(_, ty)| !ty.is_error())
                            .collect();
                        self.report_uninferred_type_params(&emeta.name, &generics, &bound, span);
                    }
                    enum_ty
                }
                EnumVariantMetaKind::Tuple(params) => {
                    let (open_ty, subst) = self.enum_instance(&emeta.name, None, true);
                    Ty::Fn {
                        params: params.iter().map(|p| p.substitute(&subst)).collect(),
                        ret: Box::new(open_ty),
                    }
                }
                EnumVariantMetaKind::Struct(_) => {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "Struct variant '{}.{}' must be constructed with '{{ ... }}'.",
                            emeta.name, variant.name
                        ),
                        span,
                        "expected struct literal fields '{ ... }'",
                    );
                    enum_ty
                }
            };
            return HirExpr {
                kind: HirExprKind::EnumVariant {
                    enum_id,
                    variant: variant.name.clone(),
                },
                ty,
                span,
            };
        }

        let checked_base = self.check_expr(base, None);
        let checked_base = match self.ffi_struct_field(checked_base, field, span) {
            Ok(projected) => return projected,
            Err(base) => *base,
        };
        let field_ty = match &checked_base.ty {
            Ty::Named { name, args } => {
                if let Some((generic_params, sfields)) = self.lowerer.lookup_struct_info(name) {
                    if let Some(fmeta) = sfields.iter().find(|f| f.name == field.name) {
                        self.record_field_use(fmeta, name, field);
                        let subst: HashMap<String, Ty> = generic_params
                            .into_iter()
                            .zip(args.iter().cloned())
                            .collect();
                        fmeta.ty.substitute(&subst)
                    } else {
                        self.lowerer.emit_error(
                            ErrorCode::E4008,
                            format!("Unknown field '{}' on struct '{name}'.", field.name),
                            field.span,
                            format!("no field '{}' on struct '{name}'", field.name),
                        );
                        Ty::Error
                    }
                } else if name == "std.arena.Id" {
                    match field.name.as_str() {
                        "index" | "generation" => Ty::U32,
                        _ => {
                            self.lowerer.emit_error(
                                ErrorCode::E4008,
                                format!("Unknown field '{}' on 'std.arena.Id'.", field.name),
                                field.span,
                                "'std.arena.Id' has fields 'index' and 'generation'",
                            );
                            Ty::Error
                        }
                    }
                } else if name == "std.arena.Pool" {
                    if field.name == "len" {
                        // `p.len` reads like `xs.len`; code generation implements it as `p.len()`.
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::Method {
                                    receiver: Box::new(checked_base),
                                    method: "len".into(),
                                    trait_name: None,
                                    is_mut_self: false,
                                    param_muts: Vec::new(),
                                },
                                args: Vec::new(),
                            },
                            ty: Ty::I64,
                            span,
                        };
                    }
                    self.lowerer.emit_error(
                        ErrorCode::E4008,
                        format!("Unknown field '{}' on struct '{name}'.", field.name),
                        field.span,
                        "'std.arena.Pool' has the 'len' property",
                    );
                    Ty::Error
                } else {
                    Ty::Error
                }
            }
            Ty::List(_) | Ty::Map { .. } | Ty::Str if field.name == "len" => Ty::I64,
            Ty::List(_) | Ty::Map { .. } | Ty::Str => {
                self.lowerer.emit_error(
                    ErrorCode::E4008,
                    format!(
                        "Unknown field '{}' on type '{}'.",
                        field.name, checked_base.ty
                    ),
                    field.span,
                    "the only field-style property on this type is 'len'",
                );
                Ty::Error
            }
            Ty::Tuple(elems) => {
                if let Ok(idx) = field.name.parse::<usize>() {
                    if let Some(elem_ty) = elems.get(idx) {
                        elem_ty.clone()
                    } else {
                        self.lowerer.emit_error(
                            ErrorCode::E4008,
                            format!(
                                "Tuple index '.{idx}' out of bounds for tuple of length {}.",
                                elems.len()
                            ),
                            field.span,
                            format!("tuple only has {} element(s)", elems.len()),
                        );
                        Ty::Error
                    }
                } else {
                    self.lowerer.emit_error(
                        ErrorCode::E4008,
                        format!(
                            "Unknown field '{}' on tuple '{}'.",
                            field.name, checked_base.ty
                        ),
                        field.span,
                        "expected numeric tuple index (e.g. '.0')",
                    );
                    Ty::Error
                }
            }
            Ty::Optional(_) | Ty::Result { .. } => {
                self.lowerer.emit_error(
                    ErrorCode::E4008,
                    format!(
                        "Unknown field '{}' on type '{}'.",
                        field.name, checked_base.ty
                    ),
                    field.span,
                    "use 'match', '?' or '??' to read the payload",
                );
                Ty::Error
            }
            Ty::Error => Ty::Error,
            other => {
                self.lowerer.emit_error(
                    ErrorCode::E4008,
                    format!("Cannot access field '{}' on type '{other}'.", field.name),
                    field.span,
                    "field access requires a struct or tuple value",
                );
                Ty::Error
            }
        };

        HirExpr {
            kind: HirExprKind::Field {
                base: Box::new(checked_base),
                field: field.name.clone(),
                field_span: field.span,
            },
            ty: field_ty,
            span,
        }
    }

    /// The type arguments a literal of generic type `type_name` starts from: the explicit ones
    /// (`Box<str> { … }`), else those of the expected type (`let b: Box<str> = Box { … }`).
    /// Field values and constructor arguments bind the rest.
    fn seed_generic_args(
        &mut self,
        type_name: &str,
        generic_params: &[String],
        explicit: &[ast::TypeExpr],
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HashMap<String, Ty> {
        let mut seeded = HashMap::new();
        if !explicit.is_empty() {
            if explicit.len() != generic_params.len() {
                self.lowerer.emit_error(
                    ErrorCode::E4003,
                    format!(
                        "'{type_name}' takes {} type argument(s), found {}.",
                        generic_params.len(),
                        explicit.len()
                    ),
                    span,
                    format!("expected {} type argument(s)", generic_params.len()),
                );
            }
            for (g, arg) in generic_params.iter().zip(explicit) {
                let ty = self.lowerer.resolve_type(arg);
                seeded.insert(g.clone(), ty);
            }
            return seeded;
        }
        let mut expect_ty = expect_ty;
        while let Some(Ty::Optional(inner)) = expect_ty {
            expect_ty = Some(inner.as_ref());
        }
        if let Some(Ty::Named { name, args }) = expect_ty
            && name == type_name
            && args.len() == generic_params.len()
        {
            for (g, arg) in generic_params.iter().zip(args) {
                if !arg.is_error() {
                    seeded.insert(g.clone(), arg.clone());
                }
            }
        }
        seeded
    }

    fn check_struct_lit(
        &mut self,
        path: &ast::Path,
        generic_args: &[ast::TypeExpr],
        fields: &[ast::StructLitField],
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HirExpr {
        // Resolve `StructName`, `alias.StructName`, `EnumName.VariantName`, or `alias.EnumName.VariantName`
        let (struct_id, enum_variant, type_name, generic_params, expected_fields) = match path
            .segments
            .as_slice()
        {
            [single] => {
                if let Some(&sid) = self.lowerer.struct_map.get(&single.name) {
                    let smeta = self.lowerer.structs[sid.0].clone();
                    self.lowerer
                        .record_definition(single.span, None, smeta.span);
                    self.lowerer.record_api_use(
                        single.span,
                        None,
                        &ApiKey::Type(single.name.clone()),
                    );
                    (
                        Some(sid),
                        None,
                        smeta.name,
                        smeta.generic_params,
                        smeta.fields,
                    )
                } else {
                    self.lowerer.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined struct '{}'.", single.name),
                        single.span,
                        format!("struct '{}' is not defined", single.name),
                    );
                    for f in fields {
                        let _ = self.check_expr(&f.value, None);
                    }
                    return HirExpr {
                        kind: HirExprKind::Error,
                        ty: Ty::Error,
                        span,
                    };
                }
            }
            [first_seg, second_seg] => {
                // Check imported `alias.StructName { ... }` first
                if let Some((mod_path, _)) =
                    self.lowerer.import_aliases.get(&first_seg.name).cloned()
                {
                    // `c.Point { x: 1, y: 2 }`: a C struct passed by value (FFI-6).
                    if mod_path.starts_with(avocet_ffi::C_MODULE_PREFIX) {
                        let ty = match self.lowerer.c_struct_ty(&mod_path, &second_seg.name) {
                            Ok(ty) => ty,
                            Err(reason) => {
                                self.lowerer.emit_error(
                                    ErrorCode::E4002,
                                    format!("Cannot construct C type '{}': {reason}.", second_seg.name),
                                    second_seg.span,
                                    "only C structs with a c_layout of scalars, pointers and nested c_layout structs can be built",
                                );
                                for f in fields {
                                    let _ = self.check_expr(&f.value, None);
                                }
                                return HirExpr {
                                    kind: HirExprKind::Error,
                                    ty: Ty::Error,
                                    span,
                                };
                            }
                        };
                        let Ty::Named { name, .. } = &ty else {
                            unreachable!("C structs are named types")
                        };
                        let (_, fmetas) = self
                            .lowerer
                            .lookup_struct_info(name)
                            .expect("c_struct_ty registers the struct");
                        (None, None, name.clone(), Vec::new(), fmetas)
                    } else if let Some(export) =
                        self.lowerer.registry.and_then(|r| r.get(&mod_path))
                    {
                        self.lowerer.record_definition(
                            first_seg.span,
                            Some(&mod_path),
                            ByteSpan::default(),
                        );
                        if let Some((is_pub, hs)) = export.structs.get(&second_seg.name).cloned() {
                            if !is_pub {
                                self.lowerer.emit_error(
                                        ErrorCode::E4011,
                                        format!(
                                            "Struct '{}' from module '{}' is private; mark it 'pub struct' to construct it here.",
                                            second_seg.name, mod_path
                                        ),
                                        second_seg.span,
                                        "private struct cannot be accessed outside its module",
                                    );
                            } else {
                                self.lowerer.record_definition(
                                    second_seg.span,
                                    Some(&mod_path),
                                    hs.span,
                                );
                                self.lowerer.record_api_use(
                                    first_seg.span.merge(second_seg.span),
                                    Some(&mod_path),
                                    &ApiKey::Type(second_seg.name.clone()),
                                );
                            }
                            let mut fmetas: Vec<StructFieldMeta> =
                                hs.fields.iter().map(StructFieldMeta::from).collect();
                            if !is_pub {
                                // The private struct is reported, so its fields are not.
                                fmetas.iter_mut().for_each(|field| field.is_pub = true);
                            }
                            (
                                None,
                                None,
                                format!("{mod_path}.{}", hs.name),
                                hs.generic_params,
                                fmetas,
                            )
                        } else {
                            self.lowerer.emit_error(
                                ErrorCode::E4002,
                                format!(
                                    "Undefined struct '{}' in module '{mod_path}'.",
                                    second_seg.name
                                ),
                                second_seg.span,
                                format!("module '{mod_path}' has no struct '{}'", second_seg.name),
                            );
                            return HirExpr {
                                kind: HirExprKind::Error,
                                ty: Ty::Error,
                                span,
                            };
                        }
                    } else {
                        self.lowerer.emit_error(
                            ErrorCode::E4002,
                            format!("Undefined module '{mod_path}'."),
                            first_seg.span,
                            "module not found",
                        );
                        return HirExpr {
                            kind: HirExprKind::Error,
                            ty: Ty::Error,
                            span,
                        };
                    }
                } else if let Some(&eid) = self.lowerer.enum_map.get(&first_seg.name) {
                    let emeta = self.lowerer.enums[eid.0].clone();
                    self.lowerer
                        .record_definition(first_seg.span, None, emeta.span);
                    self.lowerer.record_api_use(
                        first_seg.span,
                        None,
                        &ApiKey::Type(first_seg.name.clone()),
                    );
                    let Some(vmeta) = emeta.variants.iter().find(|v| v.name == second_seg.name)
                    else {
                        self.lowerer.emit_error(
                            ErrorCode::E4008,
                            format!(
                                "Unknown variant '{}' on enum '{}'.",
                                second_seg.name, emeta.name
                            ),
                            second_seg.span,
                            format!("no variant '{}' on enum '{}'", second_seg.name, emeta.name),
                        );
                        return HirExpr {
                            kind: HirExprKind::Error,
                            ty: Ty::Error,
                            span,
                        };
                    };
                    self.lowerer
                        .record_definition(second_seg.span, None, vmeta.span);
                    match &vmeta.kind {
                        EnumVariantMetaKind::Struct(sfields) => (
                            None,
                            Some((eid, vmeta.name.clone())),
                            emeta.name,
                            emeta.generic_params.clone(),
                            sfields.clone(),
                        ),
                        _ => {
                            self.lowerer.emit_error(
                                ErrorCode::E4001,
                                format!(
                                    "Enum variant '{}.{}' is not a struct variant.",
                                    emeta.name, vmeta.name
                                ),
                                span,
                                "variant does not take named '{ ... }' fields",
                            );
                            return HirExpr {
                                kind: HirExprKind::Error,
                                ty: Ty::Error,
                                span,
                            };
                        }
                    }
                } else {
                    self.lowerer.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined enum or module '{}'.", first_seg.name),
                        first_seg.span,
                        format!("'{}' is not defined", first_seg.name),
                    );
                    return HirExpr {
                        kind: HirExprKind::Error,
                        ty: Ty::Error,
                        span,
                    };
                }
            }
            [mod_seg, enum_seg, var_seg] => {
                let Some((mod_path, _)) = self.lowerer.import_aliases.get(&mod_seg.name).cloned()
                else {
                    self.lowerer.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined module alias '{}'.", mod_seg.name),
                        mod_seg.span,
                        "module is not imported",
                    );
                    return HirExpr {
                        kind: HirExprKind::Error,
                        ty: Ty::Error,
                        span,
                    };
                };
                let Some(export) = self.lowerer.registry.and_then(|r| r.get(&mod_path)) else {
                    self.lowerer.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined module '{mod_path}'."),
                        mod_seg.span,
                        "module not found",
                    );
                    return HirExpr {
                        kind: HirExprKind::Error,
                        ty: Ty::Error,
                        span,
                    };
                };
                let Some((is_pub, he)) = export.enums.get(&enum_seg.name).cloned() else {
                    self.lowerer.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined enum '{}' in module '{mod_path}'.", enum_seg.name),
                        enum_seg.span,
                        format!("module '{mod_path}' has no enum '{}'", enum_seg.name),
                    );
                    return HirExpr {
                        kind: HirExprKind::Error,
                        ty: Ty::Error,
                        span,
                    };
                };
                self.lowerer
                    .record_definition(mod_seg.span, Some(&mod_path), ByteSpan::default());
                if !is_pub {
                    self.lowerer.emit_error(
                            ErrorCode::E4011,
                            format!(
                                "Enum '{}' from module '{}' is private; mark it 'pub enum' to construct it here.",
                                enum_seg.name, mod_path
                            ),
                            enum_seg.span,
                            "private enum cannot be accessed outside its module",
                        );
                } else {
                    self.lowerer
                        .record_definition(enum_seg.span, Some(&mod_path), he.span);
                    self.lowerer.record_api_use(
                        mod_seg.span.merge(enum_seg.span),
                        Some(&mod_path),
                        &ApiKey::Type(enum_seg.name.clone()),
                    );
                }
                let Some(vmeta) = he.variants.iter().find(|v| v.name == var_seg.name) else {
                    self.lowerer.emit_error(
                        ErrorCode::E4008,
                        format!(
                            "Unknown variant '{}' on enum '{}.{}'.",
                            var_seg.name, mod_path, he.name
                        ),
                        var_seg.span,
                        format!("no variant '{}' on enum '{}'", var_seg.name, he.name),
                    );
                    return HirExpr {
                        kind: HirExprKind::Error,
                        ty: Ty::Error,
                        span,
                    };
                };
                if is_pub {
                    self.lowerer
                        .record_definition(var_seg.span, Some(&mod_path), vmeta.span);
                }
                match &vmeta.kind {
                    HirEnumVariantKind::Struct(sfields) => {
                        let fmetas = sfields.iter().map(StructFieldMeta::from).collect();
                        (
                            None,
                            Some((he.id, vmeta.name.clone())),
                            format!("{mod_path}.{}", he.name),
                            he.generic_params.clone(),
                            fmetas,
                        )
                    }
                    _ => {
                        self.lowerer.emit_error(
                            ErrorCode::E4001,
                            format!(
                                "Enum variant '{}.{}.{}' is not a struct variant.",
                                mod_path, he.name, vmeta.name
                            ),
                            span,
                            "variant does not take named '{ ... }' fields",
                        );
                        return HirExpr {
                            kind: HirExprKind::Error,
                            ty: Ty::Error,
                            span,
                        };
                    }
                }
            }
            _ => {
                self.lowerer.emit_error(
                    ErrorCode::E4002,
                    "Unsupported multi-segment struct literal path.",
                    path.span,
                    "expected 'StructName', 'module.StructName', or 'EnumName.Variant'",
                );
                return HirExpr {
                    kind: HirExprKind::Error,
                    ty: Ty::Error,
                    span,
                };
            }
        };

        let mut seen: HashMap<String, ByteSpan> = HashMap::new();
        let mut lowered_fields = Vec::with_capacity(fields.len());
        let errors_before = self.error_count();
        let mut inferred_generics =
            self.seed_generic_args(&type_name, &generic_params, generic_args, expect_ty, span);

        for f in fields {
            if let Some(&prev) = seen.get(&f.name.name) {
                self.lowerer.emit_duplicate(&f.name.name, f.name.span, prev);
            } else {
                seen.insert(f.name.name.clone(), f.name.span);
            }

            if let Some(meta) = expected_fields.iter().find(|ef| ef.name == f.name.name) {
                if f.name.span != f.value.span || !meta.is_accessible(&type_name) {
                    self.record_field_use(meta, &type_name, &f.name);
                }
                let expected_field_ty = if generic_params.is_empty() {
                    Some(meta.ty.clone())
                } else {
                    // Parameters no field has bound yet are left open (`[<error>]`), so `[]`
                    // does not bind `T` to itself.
                    let mut hint = inferred_generics.clone();
                    for g in &generic_params {
                        hint.entry(g.clone()).or_insert(Ty::Error);
                    }
                    let sub = meta.ty.substitute(&hint);
                    (!sub.is_error()).then_some(sub)
                };
                let checked = self.check_expr(&f.value, expected_field_ty.as_ref());
                if !generic_params.is_empty() {
                    Ty::infer_generic_bindings(
                        &meta.ty,
                        &checked.ty,
                        &generic_params,
                        &mut inferred_generics,
                    );
                }
                let final_expected = meta.ty.substitute(&inferred_generics);
                self.expect_assignable(
                    &final_expected,
                    &checked.ty,
                    checked.span,
                    &format!("field '{}' of '{}'", f.name.name, type_name),
                );
                let mut checked = checked;
                coerce_optional(&mut checked, &final_expected);
                lowered_fields.push(HirStructLitField {
                    name: f.name.name.clone(),
                    value: checked,
                    span: f.span,
                });
            } else {
                self.lowerer.emit_error(
                    ErrorCode::E4008,
                    format!("Unknown field '{}' on '{}'.", f.name.name, type_name),
                    f.name.span,
                    format!("'{}' has no field '{}'", type_name, f.name.name),
                );
                let checked = self.check_expr(&f.value, None);
                lowered_fields.push(HirStructLitField {
                    name: f.name.name.clone(),
                    value: checked,
                    span: f.span,
                });
            }
        }

        // Verify all required fields (those without defaults) are initialized
        for meta in &expected_fields {
            if !meta.has_default && !seen.contains_key(&meta.name) {
                if !meta.is_accessible(&type_name) {
                    let module = type_name.rsplit_once('.').map_or("", |(module, _)| module);
                    self.lowerer.emit_error(
                        ErrorCode::E4011,
                        format!(
                            "Cannot construct '{type_name}' here: its private field '{}' has no default; create the value with a function of module '{module}'.",
                            meta.name
                        ),
                        span,
                        format!(
                            "private field '{}' cannot be set outside its defining module",
                            meta.name
                        ),
                    );
                    continue;
                }
                let ty_disp = meta.ty.substitute(&inferred_generics);
                self.lowerer.emit_error(
                    ErrorCode::E4009,
                    format!(
                        "Missing required field '{}' (type '{}') in '{}' literal.",
                        meta.name, ty_disp, type_name
                    ),
                    span,
                    format!("missing required field '{}: {}'", meta.name, ty_disp),
                );
            }
        }
        if self.error_count() == errors_before {
            let local = type_name
                .rsplit('.')
                .next()
                .unwrap_or(&type_name)
                .to_string();
            self.report_uninferred_type_params(&local, &generic_params, &inferred_generics, span);
        }

        // Omitted fields take their declared default, evaluated on each construction. A type of
        // another module evaluates it there, through the function that module exports.
        let (module, local_type) = match type_name.rsplit_once('.') {
            Some((module, name)) => (Some(module.to_string()), name.to_string()),
            None => (None, type_name.clone()),
        };
        let default_owner = match &enum_variant {
            Some((_, variant)) => format!("{local_type}.{variant}"),
            None => local_type,
        };
        for meta in &expected_fields {
            if !meta.has_default || seen.contains_key(&meta.name) {
                continue;
            }
            let ty = meta.ty.substitute(&inferred_generics);
            let value = match &module {
                Some(module) => default_thunk_call(
                    module,
                    field_default_thunk_name(&default_owner, &meta.name),
                    ty,
                    span,
                ),
                None => {
                    let Some(default) = self
                        .lowerer
                        .field_defaults
                        .get(&(default_owner.clone(), meta.name.clone()))
                        .cloned()
                    else {
                        continue;
                    };
                    let what = if enum_variant.is_some() {
                        "variant field default value"
                    } else {
                        "field default value"
                    };
                    self.check_default(&default, &ty, what)
                }
            };
            lowered_fields.push(HirStructLitField {
                name: meta.name.clone(),
                value,
                span,
            });
        }

        let resolved_args: Vec<Ty> = generic_params
            .iter()
            .map(|g| inferred_generics.get(g).cloned().unwrap_or(Ty::Error))
            .collect();

        HirExpr {
            kind: HirExprKind::StructLit {
                struct_id,
                enum_variant,
                fields: lowered_fields,
            },
            ty: Ty::Named {
                name: type_name,
                args: resolved_args,
            },
            span,
        }
    }

    fn check_try_checked(&mut self, checked: HirExpr, span: ByteSpan) -> HirExpr {
        if !self.active_defaults.is_empty() {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                "'?' is not allowed in a default argument.",
                span,
                "early return from a default argument",
            );
        }
        match &checked.ty {
            Ty::Optional(_) => self.learn_return(&Ty::Optional(Box::new(Ty::Error))),
            Ty::Result { err, .. } => self.learn_return(&Ty::Result {
                ok: Box::new(Ty::Error),
                err: err.clone(),
            }),
            _ => {}
        }
        let fn_ret = self.return_type.clone();
        let ty = match &checked.ty {
            Ty::Optional(t) => {
                if !matches!(fn_ret, Ty::Optional(_) | Ty::Error) {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "Cannot use '?' on optional type '{}' in a function returning '{}'.",
                            checked.ty, fn_ret
                        ),
                        span,
                        "enclosing function must return an optional type 'T?'",
                    );
                }
                t.as_ref().clone()
            }
            Ty::Result { ok, err } => {
                match &fn_ret {
                    Ty::Result { err: fn_err, .. } => {
                        if !fn_err.is_assignable_from(err) {
                            self.lowerer.emit_error(
                                ErrorCode::E4001,
                                format!(
                                    "Cannot propagate error type '{err}' with '?' in function returning '{fn_ret}'."
                                ),
                                span,
                                format!("error type '{err}' does not match '{fn_err}'"),
                            );
                        }
                    }
                    Ty::Error => {}
                    _ => {
                        self.lowerer.emit_error(
                            ErrorCode::E4001,
                            format!(
                                "Cannot use '?' on '{}' in a function returning '{}'.",
                                checked.ty, fn_ret
                            ),
                            span,
                            "enclosing function must return 'Result<T, E>'",
                        );
                    }
                }
                ok.as_ref().clone()
            }
            Ty::Error => Ty::Error,
            other => {
                self.lowerer.emit_error(
                    ErrorCode::E4001,
                    format!(
                        "Operator '?' can only be applied to 'Option<T>' ('T?') or 'Result<T, E>', found '{other}'."
                    ),
                    span,
                    format!("cannot apply '?' to '{other}'"),
                );
                Ty::Error
            }
        };
        HirExpr {
            kind: HirExprKind::Try(Box::new(checked)),
            ty,
            span,
        }
    }

    fn check_binary(
        &mut self,
        op: ast::BinaryOp,
        left: &ast::Expr,
        right: &ast::Expr,
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HirExpr {
        match op {
            ast::BinaryOp::And | ast::BinaryOp::Or => {
                let l = self.check_expr(left, Some(&Ty::Bool));
                let was_dead = self.unreachable_bounds;
                self.unreachable_bounds |= matches!(
                    (op, self.known_integer(&l)),
                    (ast::BinaryOp::And, Some(0)) | (ast::BinaryOp::Or, Some(1))
                );
                let r = self.check_expr(right, Some(&Ty::Bool));
                self.unreachable_bounds = was_dead;
                self.expect_assignable(&Ty::Bool, &l.ty, l.span, "logical operator LHS");
                self.expect_assignable(&Ty::Bool, &r.ty, r.span, "logical operator RHS");
                HirExpr {
                    kind: HirExprKind::Binary {
                        op,
                        left: Box::new(l),
                        right: Box::new(r),
                    },
                    ty: Ty::Bool,
                    span,
                }
            }
            ast::BinaryOp::Coalesce => {
                let mut l = self.check_expr(left, None);
                let inner_expect = match &l.ty {
                    Ty::Optional(inner) if !inner.is_error() => Some(inner.as_ref()),
                    Ty::Result { ok, .. } if !ok.is_error() => Some(ok.as_ref()),
                    _ => expect_ty,
                };
                let mut r = self.check_expr(right, inner_expect);
                let ty = match &l.ty {
                    Ty::Optional(inner) if !inner.is_error() => {
                        self.expect_assignable(inner, &r.ty, r.span, "'??' fallback");
                        coerce_optional(&mut r, inner);
                        inner.as_ref().clone()
                    }
                    Ty::Result { ok, .. } if !ok.is_error() => {
                        self.expect_assignable(ok, &r.ty, r.span, "'??' fallback");
                        coerce_optional(&mut r, ok);
                        ok.as_ref().clone()
                    }
                    Ty::Optional(_) | Ty::Result { .. } | Ty::Error => r.ty.clone(),
                    other => {
                        self.lowerer.emit_error(
                            ErrorCode::E4001,
                            format!(
                                "Operator '??' requires 'Option<T>' ('T?') or 'Result<T, E>' on left-hand side, found '{other}'."
                            ),
                            l.span,
                            format!("expected optional or Result type, found '{other}'"),
                        );
                        r.ty.clone()
                    }
                };
                // `none ?? 3` takes the type of the optional from the fallback.
                if matches!(l.kind, HirExprKind::NoneLit) {
                    refine_branch_ty(&mut l, &Ty::Optional(Box::new(ty.clone())));
                }
                HirExpr {
                    kind: HirExprKind::Binary {
                        op,
                        left: Box::new(l),
                        right: Box::new(r),
                    },
                    ty,
                    span,
                }
            }
            ast::BinaryOp::Eq | ast::BinaryOp::Ne => {
                let mut l = self.check_expr(left, None);
                self.compared = Some(right.span);
                let mut r = self.check_expr(right, Some(&l.ty));
                self.compared = None;
                // Assignment permits implicit optional wrapping; equality has no such
                // conversion. Require compatibility in both directions, while retaining
                // Error placeholders for `none` and uninferred constructor payloads.
                let compatible = l.ty.is_assignable_from(&r.ty) && r.ty.is_assignable_from(&l.ty);
                if compatible {
                    let compares_none = matches!(&l.kind, HirExprKind::NoneLit)
                        || matches!(&r.kind, HirExprKind::NoneLit);
                    let err_span = if matches!(l.kind, HirExprKind::NoneLit) {
                        r.span
                    } else {
                        l.span
                    };
                    let mut compared_ty = merge_eq_ty(&l.ty, &r.ty);
                    // With no expected type, `Ok(none) == Ok(none)` leaves the error type and the
                    // optional's payload open. Neither is read, so they default to `()`.
                    if !compares_none && !expr_has_error_leaf(&l) && !expr_has_error_leaf(&r) {
                        compared_ty = default_uninferred_parts(&compared_ty);
                    }
                    if !contains_error_ty(&compared_ty) {
                        refine_expr_ty(&mut l, &compared_ty);
                        refine_expr_ty(&mut r, &compared_ty);
                    }
                    if !contains_error_ty(&compared_ty) {
                        self.plan_equality(op, &compared_ty, span, compares_none, err_span);
                    }
                }
                let expected_ty = if !expr_has_error_leaf(&l) {
                    default_uninferred_parts(&l.ty)
                } else {
                    l.ty.clone()
                };
                let actual_ty = if !expr_has_error_leaf(&r) {
                    default_uninferred_parts(&r.ty)
                } else {
                    r.ty.clone()
                };
                if !compatible && expected_ty.is_assignable_from(&actual_ty) {
                    let diag = build_type_mismatch(
                        self.lowerer.source,
                        "equality comparison",
                        &expected_ty.to_string(),
                        &actual_ty.to_string(),
                        r.span,
                        classify_type_mismatch_fix(&expected_ty, &actual_ty, &self.return_type),
                    );
                    self.lowerer.diagnostics.push(diag);
                } else {
                    self.expect_assignable(&expected_ty, &actual_ty, r.span, "equality comparison");
                }
                HirExpr {
                    kind: HirExprKind::Binary {
                        op,
                        left: Box::new(l),
                        right: Box::new(r),
                    },
                    ty: Ty::Bool,
                    span,
                }
            }
            ast::BinaryOp::Lt | ast::BinaryOp::Le | ast::BinaryOp::Gt | ast::BinaryOp::Ge => {
                let l = self.check_expr(left, None);
                let r = self.check_expr(right, Some(&l.ty));
                if l.ty == Ty::Str {
                    // Strings order by code point: `a < b` is `a.compare(b) < 0`.
                    self.expect_assignable(&l.ty, &r.ty, r.span, "ordering comparison");
                    return self.str_ordering(op, l, r, span);
                }
                if !l.ty.is_error() && !l.ty.is_numeric() && !std_sys::is_time_scalar(&l.ty) {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "Ordering comparison requires numeric or str operands, found '{}'.",
                            l.ty
                        ),
                        l.span,
                        "expected numeric type",
                    );
                }
                self.expect_assignable(&l.ty, &r.ty, r.span, "ordering comparison");
                HirExpr {
                    kind: HirExprKind::Binary {
                        op,
                        left: Box::new(l),
                        right: Box::new(r),
                    },
                    ty: Ty::Bool,
                    span,
                }
            }
            ast::BinaryOp::BitAnd
            | ast::BinaryOp::BitXor
            | ast::BinaryOp::BitOr
            | ast::BinaryOp::Shl
            | ast::BinaryOp::Shr => {
                // The operands have the type of the result, as in arithmetic. A shift count
                // has its own type.
                let l = self.check_expr(left, expect_ty);
                let rhs_hint = if matches!(op, ast::BinaryOp::Shl | ast::BinaryOp::Shr) {
                    None
                } else {
                    Some(&l.ty)
                };
                let r = self.check_expr(right, rhs_hint);
                if !l.ty.is_error() && !l.ty.is_int() {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "Bitwise operator requires integer operands, found '{}'.",
                            l.ty
                        ),
                        l.span,
                        "expected integer type",
                    );
                }
                if !r.ty.is_error() && !r.ty.is_int() {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "Bitwise operator requires integer operands, found '{}'.",
                            r.ty
                        ),
                        r.span,
                        "expected integer type",
                    );
                }
                if !matches!(op, ast::BinaryOp::Shl | ast::BinaryOp::Shr) {
                    self.expect_assignable(&l.ty, &r.ty, r.span, "bitwise operation");
                }
                HirExpr {
                    kind: HirExprKind::Binary {
                        op,
                        left: Box::new(l.clone()),
                        right: Box::new(r),
                    },
                    ty: l.ty,
                    span,
                }
            }
            ast::BinaryOp::Add
            | ast::BinaryOp::Sub
            | ast::BinaryOp::Mul
            | ast::BinaryOp::Div
            | ast::BinaryOp::Mod => {
                let l = self.check_expr(left, expect_ty);
                let rhs_hint = match expect_ty {
                    Some(exp) if exp.is_numeric() && l.ty != *exp => Some(exp),
                    _ => Some(&l.ty),
                };
                let r = self.check_expr(right, rhs_hint);
                if op == ast::BinaryOp::Add && l.ty == Ty::Str {
                    self.expect_assignable(&Ty::Str, &r.ty, r.span, "string concatenation");
                    return HirExpr {
                        kind: HirExprKind::Binary {
                            op,
                            left: Box::new(l),
                            right: Box::new(r),
                        },
                        ty: Ty::Str,
                        span,
                    };
                }
                // `Duration +/- Duration` is a `Duration` (signed nanoseconds).
                if l.ty == std_sys::duration_ty()
                    && matches!(op, ast::BinaryOp::Add | ast::BinaryOp::Sub)
                {
                    self.expect_assignable(&l.ty, &r.ty, r.span, "duration arithmetic");
                    let ty = l.ty.clone();
                    return HirExpr {
                        kind: HirExprKind::Binary {
                            op,
                            left: Box::new(l),
                            right: Box::new(r),
                        },
                        ty,
                        span,
                    };
                }
                if matches!(op, ast::BinaryOp::Mod) && !l.ty.is_error() && !l.ty.is_int() {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "Modulo operator '%' requires integer operands, found '{}'.",
                            l.ty
                        ),
                        l.span,
                        "expected integer type",
                    );
                } else if !l.ty.is_error() && !l.ty.is_numeric() {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "Arithmetic operator requires numeric operands, found '{}'.",
                            l.ty
                        ),
                        l.span,
                        "expected numeric type",
                    );
                }
                let ty = if let Some(exp) = expect_ty
                    && exp.is_numeric()
                    && l.ty.is_numeric()
                    && r.ty == *exp
                    && l.ty != *exp
                {
                    // Bidirectional check: RHS matches expected numeric type, so LHS is the
                    // operand that requires an explicit conversion (prevents cascading errors).
                    self.expect_assignable(exp, &l.ty, l.span, "arithmetic operation");
                    exp.clone()
                } else {
                    self.expect_assignable(&l.ty, &r.ty, r.span, "arithmetic operation");
                    l.ty.clone()
                };
                HirExpr {
                    kind: HirExprKind::Binary {
                        op,
                        left: Box::new(l),
                        right: Box::new(r),
                    },
                    ty,
                    span,
                }
            }
        }
    }

    /// Returns `true` if `expr` refers to the built-in `std.par` namespace (`std.par` or `par` alias).
    fn is_std_par_expr(&self, expr: &ast::Expr) -> bool {
        match &expr.kind {
            ast::ExprKind::Field { base, field } if field.name == "par" => {
                matches!(&base.kind, ast::ExprKind::Ident(s) if s.name == "std" && self.lookup_local("std").is_none())
            }
            ast::ExprKind::Ident(alias) if self.lookup_local(&alias.name).is_none() => self
                .lowerer
                .import_aliases
                .get(&alias.name)
                .is_some_and(|(m, _)| m == "std.par"),
            _ => false,
        }
    }

    fn is_std_math_expr(&self, expr: &ast::Expr) -> bool {
        match &expr.kind {
            ast::ExprKind::Field { base, field } if field.name == "math" => {
                matches!(&base.kind, ast::ExprKind::Ident(s) if s.name == "std" && self.lookup_local("std").is_none())
            }
            ast::ExprKind::Ident(alias) if self.lookup_local(&alias.name).is_none() => self
                .lowerer
                .import_aliases
                .get(&alias.name)
                .is_some_and(|(m, _)| m == "std.math"),
            _ => false,
        }
    }

    /// Returns `true` if `expr` refers to the built-in `std.arena.Pool` type
    /// (`Pool`, `arena.Pool`, or `std.arena.Pool`) and is not shadowed locally.
    fn is_arena_pool_type_expr(&self, expr: &ast::Expr) -> bool {
        match &expr.kind {
            ast::ExprKind::Ident(id) => {
                id.name == "Pool"
                    && self.lookup_local("Pool").is_none()
                    && !self.lowerer.struct_map.contains_key("Pool")
            }
            ast::ExprKind::Field { base, field } if field.name == "Pool" => match &base.kind {
                ast::ExprKind::Ident(alias) if self.lookup_local(&alias.name).is_none() => self
                    .lowerer
                    .import_aliases
                    .get(&alias.name)
                    .is_some_and(|(m, _)| m == "std.arena"),
                ast::ExprKind::Field {
                    base: root,
                    field: mod_name,
                } if mod_name.name == "arena" => {
                    matches!(&root.kind, ast::ExprKind::Ident(s) if s.name == "std" && self.lookup_local("std").is_none())
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn check_call(
        &mut self,
        callee: &ast::Expr,
        generic_args: &[ast::TypeExpr],
        args: &[ast::Expr],
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HirExpr {
        let resolved_generic_args: Vec<Ty> = generic_args
            .iter()
            .map(|t| self.lowerer.resolve_type(t))
            .collect();

        // Case 1: Qualified module call (`alias.func<T>(args)`) or method call (`recv.method<T>(args)`)
        if let ast::ExprKind::Field { base, field } = &callee.kind {
            // 0. RFC-0004 built-in `ffi.*` namespace and `use c` / `use py` foreign calls.
            if let Some(ffi_call) = self.try_check_ffi_call(base, field, args, expect_ty, span) {
                return ffi_call;
            }
            if self.is_std_math_expr(base) && field.name == "sqrt" {
                if resolved_generic_args.len() > 1 {
                    self.lowerer.emit_error(
                        ErrorCode::E4003,
                        "'std.math.sqrt' accepts at most one type argument.",
                        callee.span,
                        "expected at most one type argument",
                    );
                }
                let explicit_ty = resolved_generic_args.first();
                if let Some(ty) = explicit_ty
                    && !ty.is_float()
                    && !ty.is_error()
                {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!("'std.math.sqrt' requires f32 or f64, found '{ty}'."),
                        callee.span,
                        "expected f32 or f64",
                    );
                }
                if args.len() != 1 {
                    self.lowerer.emit_error(
                        ErrorCode::E4003,
                        format!("'std.math.sqrt' expects 1 argument, found {}.", args.len()),
                        span,
                        "expected 1 argument",
                    );
                }
                let mut checked = args
                    .iter()
                    .map(|arg| {
                        self.check_expr(arg, explicit_ty.or(expect_ty.filter(|ty| ty.is_float())))
                    })
                    .collect::<Vec<_>>();
                if checked.is_empty() {
                    return HirExpr {
                        kind: HirExprKind::Error,
                        ty: Ty::Error,
                        span,
                    };
                }
                let value = checked.remove(0);
                if let Some(ty) = explicit_ty {
                    self.expect_assignable(ty, &value.ty, value.span, "sqrt argument");
                }
                if !value.ty.is_float() && !value.ty.is_error() {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!("'std.math.sqrt' requires f32 or f64, found '{}'.", value.ty),
                        value.span,
                        "expected f32 or f64",
                    );
                    return HirExpr {
                        kind: HirExprKind::Error,
                        ty: Ty::Error,
                        span,
                    };
                }
                let ty = value.ty.clone();
                return HirExpr {
                    kind: HirExprKind::Call {
                        callee: HirCallee::BuiltinFloatUnary(
                            crate::hir::FloatUnaryOp::Sqrt,
                            Box::new(value),
                        ),
                        args: Vec::new(),
                    },
                    ty,
                    span,
                };
            }
            // 0b. Intrinsic standard library modules.
            if let Some(call) =
                self.try_check_std_sys_call(base, field, &resolved_generic_args, args, span)
            {
                return call;
            }

            // 1a. Imported module function call (`alias.func(args)`)
            if let ast::ExprKind::Ident(mod_alias) = &base.kind
                && self.lookup_local(&mod_alias.name).is_none()
                && let Some((mod_path, _)) =
                    self.lowerer.import_aliases.get(&mod_alias.name).cloned()
            {
                if let Some(export) = self.lowerer.registry.and_then(|r| r.get(&mod_path)) {
                    self.lowerer.record_definition(
                        mod_alias.span,
                        Some(&mod_path),
                        ByteSpan::default(),
                    );
                    if let Some((is_pub, sig)) = export.functions.get(&field.name).cloned() {
                        if !is_pub {
                            self.lowerer.emit_error(
                                ErrorCode::E4011,
                                format!(
                                    "Function '{}' from module '{}' is private; mark it 'pub fn' to call it here.",
                                    field.name, mod_path
                                ),
                                field.span,
                                "private function cannot be called outside its module",
                            );
                        } else {
                            self.lowerer
                                .record_definition(field.span, Some(&mod_path), sig.span);
                            self.lowerer.record_api_use(
                                mod_alias.span.merge(field.span),
                                Some(&mod_path),
                                &ApiKey::Fn(field.name.clone()),
                            );
                        }
                        let (lowered_args, ret_ty, param_muts) = self.check_sig_call_args(
                            &sig,
                            &resolved_generic_args,
                            args,
                            span,
                            HashMap::new(),
                            DefaultSource::Imported {
                                module: mod_path.clone(),
                                owner: field.name.clone(),
                            },
                            expect_ty,
                            callee.span,
                        );
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::ImportedFunction {
                                    module: mod_path,
                                    name: field.name.clone(),
                                    param_muts,
                                },
                                args: lowered_args,
                            },
                            ty: ret_ty,
                            span,
                        };
                    }
                    self.lowerer.emit_error(
                        ErrorCode::E4002,
                        format!(
                            "Undefined function '{}' in module '{mod_path}'.",
                            field.name
                        ),
                        field.span,
                        format!("module '{mod_path}' has no function '{}'", field.name),
                    );
                    let lowered_args = args.iter().map(|a| self.check_expr(a, None)).collect();
                    return HirExpr {
                        kind: HirExprKind::Call {
                            callee: HirCallee::Dynamic(Box::new(HirExpr {
                                kind: HirExprKind::Error,
                                ty: Ty::Error,
                                span: callee.span,
                            })),
                            args: lowered_args,
                        },
                        ty: Ty::Error,
                        span,
                    };
                }
            }

            // 1a-par. Built-in data-parallel namespace: `std.par.map`, `std.par.zip_map`, `std.par.reduce`
            if self.is_std_par_expr(base)
                && matches!(field.name.as_str(), "map" | "zip_map" | "reduce")
            {
                match field.name.as_str() {
                    "map" => {
                        let mut lowered_args = Vec::with_capacity(args.len());
                        let mut elem_ty = Ty::Error;
                        let mut out_elem = Ty::Error;
                        for (i, arg) in args.iter().enumerate() {
                            if i == 0 {
                                let xs = self.check_expr(arg, None);
                                if let Ty::List(inner) = &xs.ty {
                                    elem_ty = inner.as_ref().clone();
                                }
                                lowered_args.push(xs);
                            } else if i == 1 {
                                let hint = Ty::Fn {
                                    params: vec![elem_ty.clone()],
                                    ret: Box::new(Ty::Error),
                                };
                                let f = self.check_expr(arg, Some(&hint));
                                if let Ty::Fn { ret, .. } = &f.ty {
                                    out_elem = ret.as_ref().clone();
                                }
                                lowered_args.push(f);
                            } else {
                                lowered_args.push(self.check_expr(arg, None));
                            }
                        }
                        if out_elem.is_error() {
                            out_elem = elem_ty;
                        }
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::ImportedFunction {
                                    module: "std.par".to_string(),
                                    name: "map".to_string(),
                                    param_muts: vec![false; lowered_args.len()],
                                },
                                args: lowered_args,
                            },
                            ty: Ty::List(Box::new(out_elem)),
                            span,
                        };
                    }
                    "zip_map" => {
                        let mut lowered_args = Vec::with_capacity(args.len());
                        let mut elem_a = Ty::Error;
                        let mut elem_b = Ty::Error;
                        let mut out_elem = Ty::Error;
                        for (i, arg) in args.iter().enumerate() {
                            if i == 0 {
                                let xs = self.check_expr(arg, None);
                                if let Ty::List(inner) = &xs.ty {
                                    elem_a = inner.as_ref().clone();
                                }
                                lowered_args.push(xs);
                            } else if i == 1 {
                                let ys = self.check_expr(arg, None);
                                if let Ty::List(inner) = &ys.ty {
                                    elem_b = inner.as_ref().clone();
                                }
                                lowered_args.push(ys);
                            } else if i == 2 {
                                let hint = Ty::Fn {
                                    params: vec![elem_a.clone(), elem_b.clone()],
                                    ret: Box::new(Ty::Error),
                                };
                                let f = self.check_expr(arg, Some(&hint));
                                if let Ty::Fn { ret, .. } = &f.ty {
                                    out_elem = ret.as_ref().clone();
                                }
                                lowered_args.push(f);
                            } else {
                                lowered_args.push(self.check_expr(arg, None));
                            }
                        }
                        if out_elem.is_error() {
                            out_elem = elem_a;
                        }
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::ImportedFunction {
                                    module: "std.par".to_string(),
                                    name: "zip_map".to_string(),
                                    param_muts: vec![false; lowered_args.len()],
                                },
                                args: lowered_args,
                            },
                            ty: Ty::List(Box::new(out_elem)),
                            span,
                        };
                    }
                    "reduce" => {
                        let mut lowered_args = Vec::with_capacity(args.len());
                        let mut elem_ty = Ty::Error;
                        let mut acc_ty = Ty::Error;
                        for (i, arg) in args.iter().enumerate() {
                            if i == 0 {
                                let xs = self.check_expr(arg, None);
                                if let Ty::List(inner) = &xs.ty {
                                    elem_ty = inner.as_ref().clone();
                                }
                                lowered_args.push(xs);
                            } else if i == 1 {
                                let init = self.check_expr(arg, Some(&elem_ty));
                                acc_ty = init.ty.clone();
                                lowered_args.push(init);
                            } else if i == 2 {
                                let hint = Ty::Fn {
                                    params: vec![acc_ty.clone(), elem_ty.clone()],
                                    ret: Box::new(acc_ty.clone()),
                                };
                                let f = self.check_expr(arg, Some(&hint));
                                if let Ty::Fn { ret, .. } = &f.ty
                                    && !ret.is_error()
                                {
                                    acc_ty = ret.as_ref().clone();
                                }
                                lowered_args.push(f);
                            } else {
                                lowered_args.push(self.check_expr(arg, None));
                            }
                        }
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::ImportedFunction {
                                    module: "std.par".to_string(),
                                    name: "reduce".to_string(),
                                    param_muts: vec![false; lowered_args.len()],
                                },
                                args: lowered_args,
                            },
                            ty: acc_ty,
                            span,
                        };
                    }
                    _ => {}
                }
            }

            // 1a-arena. Built-in `std.arena.Pool` static constructors:
            // `std.arena.Pool.new<T>()`, `arena.Pool.new<T>()`, `Pool.new<T>()`, `Pool.with_capacity<T>(n)`
            if self.is_arena_pool_type_expr(base)
                && matches!(field.name.as_str(), "new" | "with_capacity")
            {
                let elem_ty = resolved_generic_args
                    .first()
                    .cloned()
                    .or_else(|| match expect_ty {
                        Some(Ty::Named { name, args })
                            if name == "std.arena.Pool" && args.len() == 1 =>
                        {
                            Some(args[0].clone())
                        }
                        _ => None,
                    })
                    .unwrap_or(Ty::Error);
                let mut lowered_args = Vec::with_capacity(args.len());
                let expected_argc = if field.name == "with_capacity" { 1 } else { 0 };
                if args.len() != expected_argc {
                    self.lowerer.emit_error(
                        ErrorCode::E4003,
                        format!(
                            "'std.arena.Pool.{}' expects {} argument(s), found {}.",
                            field.name,
                            expected_argc,
                            args.len()
                        ),
                        span,
                        format!("expected {expected_argc} argument(s)"),
                    );
                }
                for (i, arg) in args.iter().enumerate() {
                    if i == 0 && field.name == "with_capacity" {
                        let cap_expr = self.check_expr(arg, Some(&Ty::I64));
                        self.expect_assignable(
                            &Ty::I64,
                            &cap_expr.ty,
                            cap_expr.span,
                            "pool initial capacity",
                        );
                        lowered_args.push(cap_expr);
                    } else {
                        lowered_args.push(self.check_expr(arg, None));
                    }
                }
                return HirExpr {
                    kind: HirExprKind::Call {
                        callee: HirCallee::ImportedFunction {
                            module: "std.arena".to_string(),
                            name: format!("Pool.{}", field.name),
                            param_muts: vec![false; lowered_args.len()],
                        },
                        args: lowered_args,
                    },
                    ty: Ty::Named {
                        name: "std.arena.Pool".to_string(),
                        args: vec![elem_ty],
                    },
                    span,
                };
            }

            // 1a-builtin. Built-in structured concurrency namespace: `task.scope`, `task.timeout`,
            // `task.is_cancelled`, `task.sleep_ms`
            if let ast::ExprKind::Ident(id) = &base.kind
                && id.name == "task"
                && self.lookup_local("task").is_none()
                && !self.lowerer.import_aliases.contains_key("task")
            {
                match field.name.as_str() {
                    "scope" => {
                        self.async_callee = Some("task.scope".to_string());
                        let scope_ty = Ty::Named {
                            name: "TaskScope".to_string(),
                            args: Vec::new(),
                        };
                        let fn_hint = Ty::Fn {
                            params: vec![scope_ty],
                            ret: Box::new(expect_ty.cloned().unwrap_or(Ty::Error)),
                        };
                        let mut lowered_args = Vec::with_capacity(args.len());
                        if args.len() != 1 {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!(
                                    "'task.scope' expects 1 closure argument, found {}.",
                                    args.len()
                                ),
                                span,
                                "expected '|s| async { ... }' closure",
                            );
                        }
                        let mut ret_ty = expect_ty.cloned().unwrap_or(Ty::Unit);
                        for (i, arg) in args.iter().enumerate() {
                            let hint = if i == 0 { Some(&fn_hint) } else { None };
                            let checked = self.check_task_body(arg, hint);
                            if i == 0
                                && let Ty::Fn { ret, .. } = &checked.ty
                                && !ret.is_error()
                            {
                                ret_ty = ret.as_ref().clone();
                            }
                            lowered_args.push(checked);
                        }
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::ImportedFunction {
                                    module: "task".to_string(),
                                    name: "scope".to_string(),
                                    param_muts: vec![false],
                                },
                                args: lowered_args,
                            },
                            ty: ret_ty,
                            span,
                        };
                    }
                    "timeout" => {
                        self.async_callee = Some("task.timeout".to_string());
                        let mut lowered_args = Vec::with_capacity(args.len());
                        if args.len() != 2 {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!(
                                    "'task.timeout' expects 2 arguments (ms, closure), found {}.",
                                    args.len()
                                ),
                                span,
                                "expected (ms: i64, || ...)",
                            );
                        }
                        let mut inner_ret = Ty::Unit;
                        for (i, arg) in args.iter().enumerate() {
                            if i == 0 {
                                let ms_expr = self.check_expr(arg, Some(&Ty::I64));
                                self.expect_assignable(
                                    &Ty::I64,
                                    &ms_expr.ty,
                                    ms_expr.span,
                                    "timeout duration",
                                );
                                lowered_args.push(ms_expr);
                            } else {
                                let fn_hint = Ty::Fn {
                                    params: Vec::new(),
                                    ret: Box::new(Ty::Error),
                                };
                                let reported = self.lowerer.diagnostics.len();
                                let mut checked = self.check_task_body(arg, Some(&fn_hint));
                                // A timeout is an `Err(str)`, so a body that only returns
                                // `Ok(...)` has that error type.
                                let timed_out = Ty::Result {
                                    ok: Box::new(Ty::Error),
                                    err: Box::new(Ty::Str),
                                };
                                if let Ty::Fn { ret, .. } = &checked.ty
                                    && matches!(**ret, Ty::Result { .. })
                                    && ret.contains_error()
                                    && let Some(ret) = unify_branch_types(ret, &timed_out)
                                {
                                    let ret = expect_ty
                                        .and_then(|ty| unify_branch_types(&ret, ty))
                                        .unwrap_or(ret);
                                    self.lowerer.diagnostics.truncate(reported);
                                    let hint = Ty::Fn {
                                        params: Vec::new(),
                                        ret: Box::new(ret),
                                    };
                                    checked = self.check_task_body(arg, Some(&hint));
                                }
                                match &checked.ty {
                                    Ty::Fn { ret, .. } => inner_ret = ret.as_ref().clone(),
                                    other => inner_ret = other.clone(),
                                }
                                lowered_args.push(checked);
                            }
                        }
                        let ret_ty = match inner_ret {
                            Ty::Result { ok, err } => Ty::Result { ok, err },
                            other => Ty::Result {
                                ok: Box::new(other),
                                err: Box::new(Ty::Str),
                            },
                        };
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::ImportedFunction {
                                    module: "task".to_string(),
                                    name: "timeout".to_string(),
                                    param_muts: vec![false, false],
                                },
                                args: lowered_args,
                            },
                            ty: ret_ty,
                            span,
                        };
                    }
                    "is_cancelled" => {
                        let lowered_args = args.iter().map(|a| self.check_expr(a, None)).collect();
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::ImportedFunction {
                                    module: "task".to_string(),
                                    name: "is_cancelled".to_string(),
                                    param_muts: Vec::new(),
                                },
                                args: lowered_args,
                            },
                            ty: Ty::Bool,
                            span,
                        };
                    }
                    "sleep_ms" => {
                        let mut lowered_args = Vec::with_capacity(args.len());
                        for arg in args {
                            let ms_expr = self.check_expr(arg, Some(&Ty::I64));
                            self.expect_assignable(
                                &Ty::I64,
                                &ms_expr.ty,
                                ms_expr.span,
                                "sleep duration",
                            );
                            lowered_args.push(ms_expr);
                        }
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::ImportedFunction {
                                    module: "task".to_string(),
                                    name: "sleep_ms".to_string(),
                                    param_muts: vec![false],
                                },
                                args: lowered_args,
                            },
                            ty: Ty::Unit,
                            span,
                        };
                    }
                    _ => {}
                }
            }

            if let Some(call) = self.check_associated_call(
                base,
                field,
                &resolved_generic_args,
                args,
                span,
                expect_ty,
            ) {
                return call;
            }

            // 1b. Skip enum tuple variant constructors (`Enum.Variant(x)` or `alias.Enum.Variant(x)`)
            let is_local_enum = matches!(&base.kind, ast::ExprKind::Ident(id)
                if self.lookup_local(&id.name).is_none() && self.lowerer.enum_map.contains_key(&id.name));
            let is_imported_enum = if let ast::ExprKind::Field {
                base: m_expr,
                field: e_ident,
            } = &base.kind
                && let ast::ExprKind::Ident(m_alias) = &m_expr.kind
                && self.lookup_local(&m_alias.name).is_none()
                && let Some((mod_path, _)) = self.lowerer.import_aliases.get(&m_alias.name)
                && let Some(export) = self.lowerer.registry.and_then(|r| r.get(mod_path))
            {
                export.enums.contains_key(&e_ident.name)
            } else {
                false
            };

            if !is_local_enum && !is_imported_enum {
                if field.name == "enumerate"
                    && let ast::ExprKind::Range { start, end, step } = &base.kind
                {
                    let range = self.check_range(start, end, step.as_deref(), base.span);
                    if !args.is_empty() {
                        self.lowerer.emit_error(
                            ErrorCode::E4003,
                            format!(
                                "Method 'Range.enumerate' expects 0 arguments, found {}.",
                                args.len()
                            ),
                            span,
                            "expected no arguments",
                        );
                    }
                    for arg in args {
                        let _ = self.check_expr(arg, None);
                    }
                    return self.check_range_enumerate(range, span);
                }
                let checked_base = self.check_expr(base, None);
                if field.name == "clone" && !self.declares_method(&checked_base.ty, "clone") {
                    return self.check_clone(checked_base, field, args, span);
                }
                if let Some(sig) = Self::ffi_method_sig(&checked_base.ty, &field.name) {
                    return self.finish_ffi_method_call(checked_base, field, sig, args, span);
                }
                // Week 49 `std.core` / `std.collections` methods on `str`, `[T]`, numbers, `bool`.
                let checked_base = match self.check_core_method(checked_base, field, args, span) {
                    Ok(lowered) => return lowered,
                    Err(base) => base,
                };
                // The methods of a built-in type come before those of the traits it implements.
                let has_trait_method = !self
                    .declared_methods(&checked_base.ty, &field.name)
                    .is_empty();
                // Built-in combinator methods on `Result<T, E>`, `Option<T>` (`T?`), and `TaskScope`
                match &checked_base.ty {
                    Ty::Map { key, value }
                        if matches!(field.name.as_str(), "contains" | "get" | "remove") =>
                    {
                        if args.len() != 1 {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!(
                                    "Method 'Map.{}' expects 1 argument, found {}.",
                                    field.name,
                                    args.len()
                                ),
                                span,
                                "expected one key",
                            );
                        }
                        let mut lowered_args = Vec::with_capacity(args.len());
                        for arg in args {
                            let checked = self.check_expr(arg, Some(key));
                            self.expect_assignable(key, &checked.ty, checked.span, "map key");
                            lowered_args.push(checked);
                        }
                        let return_ty = if field.name == "contains" {
                            Ty::Bool
                        } else {
                            Ty::Optional(value.clone())
                        };
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::Method {
                                    receiver: Box::new(checked_base),
                                    method: field.name.clone(),
                                    trait_name: None,
                                    is_mut_self: field.name == "remove",
                                    param_muts: vec![false],
                                },
                                args: lowered_args,
                            },
                            ty: return_ty,
                            span,
                        };
                    }
                    Ty::Map { key, .. } if field.name == "keys" => {
                        if !args.is_empty() {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!(
                                    "Method 'Map.keys' expects 0 arguments, found {}.",
                                    args.len()
                                ),
                                span,
                                "expected no arguments",
                            );
                        }
                        let lowered_args =
                            args.iter().map(|arg| self.check_expr(arg, None)).collect();
                        let return_ty = Ty::List(key.clone());
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::Method {
                                    receiver: Box::new(checked_base),
                                    method: "keys".into(),
                                    trait_name: None,
                                    is_mut_self: false,
                                    param_muts: Vec::new(),
                                },
                                args: lowered_args,
                            },
                            ty: return_ty,
                            span,
                        };
                    }
                    Ty::Named {
                        name,
                        args: pool_args,
                    } if name == "std.arena.Pool"
                        && pool_args.len() == 1
                        && self.lowerer.lookup_struct_info(name).is_none()
                        && !(has_trait_method && !POOL_METHODS.contains(&field.name.as_str())) =>
                    {
                        let elem_ty = pool_args[0].clone();
                        let id_ty = Ty::Named {
                            name: "std.arena.Id".to_string(),
                            args: vec![elem_ty.clone()],
                        };
                        let (expected_params, ret_ty, is_mut_self): (Vec<Ty>, Ty, bool) =
                            match field.name.as_str() {
                                "insert" => (vec![elem_ty], id_ty, true),
                                "get" => (vec![id_ty], Ty::Optional(Box::new(elem_ty)), false),
                                "set" => (vec![id_ty, elem_ty], Ty::Bool, true),
                                "remove" => (vec![id_ty], Ty::Optional(Box::new(elem_ty)), true),
                                "contains" => (vec![id_ty], Ty::Bool, false),
                                "len" => (Vec::new(), Ty::I64, false),
                                "is_empty" => (Vec::new(), Ty::Bool, false),
                                "clear" => (Vec::new(), Ty::Unit, true),
                                _ => {
                                    self.lowerer.emit_error(
                                        ErrorCode::E4008,
                                        format!(
                                            "Unknown method '{}' on 'std.arena.Pool<{}>'.",
                                            field.name, elem_ty
                                        ),
                                        field.span,
                                        "available methods: insert, get, set, remove, contains, len, is_empty, clear",
                                    );
                                    let lowered_args =
                                        args.iter().map(|a| self.check_expr(a, None)).collect();
                                    return HirExpr {
                                        kind: HirExprKind::Call {
                                            callee: HirCallee::Method {
                                                receiver: Box::new(checked_base),
                                                method: field.name.clone(),
                                                trait_name: None,
                                                is_mut_self: false,
                                                param_muts: vec![false; args.len()],
                                            },
                                            args: lowered_args,
                                        },
                                        ty: Ty::Error,
                                        span,
                                    };
                                }
                            };
                        if args.len() != expected_params.len() {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!(
                                    "Method 'std.arena.Pool.{}' expects {} argument(s), found {}.",
                                    field.name,
                                    expected_params.len(),
                                    args.len()
                                ),
                                span,
                                format!("expected {} argument(s)", expected_params.len()),
                            );
                        }
                        let mut lowered_args = Vec::with_capacity(args.len());
                        for (i, arg) in args.iter().enumerate() {
                            let hint = expected_params.get(i);
                            let mut checked = self.check_expr(arg, hint);
                            if let Some(exp) = hint {
                                self.expect_assignable(
                                    exp,
                                    &checked.ty,
                                    checked.span,
                                    "arena pool method argument",
                                );
                                coerce_optional(&mut checked, exp);
                            }
                            lowered_args.push(checked);
                        }
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::Method {
                                    receiver: Box::new(checked_base),
                                    method: field.name.clone(),
                                    trait_name: None,
                                    is_mut_self,
                                    param_muts: vec![false; lowered_args.len()],
                                },
                                args: lowered_args,
                            },
                            ty: ret_ty,
                            span,
                        };
                    }
                    Ty::Named { name, .. } if name == "TaskScope" && field.name == "spawn" => {
                        let fn_hint = Ty::Fn {
                            params: Vec::new(),
                            ret: Box::new(Ty::Error),
                        };
                        let mut lowered_args = Vec::with_capacity(args.len());
                        if args.len() != 1 {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!(
                                    "'TaskScope.spawn' expects 1 closure argument, found {}.",
                                    args.len()
                                ),
                                span,
                                "expected '|| expr' closure",
                            );
                        }
                        let mut inner_ty = Ty::Unit;
                        for (i, arg) in args.iter().enumerate() {
                            let hint = if i == 0 { Some(&fn_hint) } else { None };
                            let checked = self.check_task_body(arg, hint);
                            if i == 0 {
                                match &checked.ty {
                                    Ty::Fn { ret, .. } => inner_ty = ret.as_ref().clone(),
                                    other => inner_ty = other.clone(),
                                }
                            }
                            lowered_args.push(checked);
                        }
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::Method {
                                    receiver: Box::new(checked_base),
                                    method: "spawn".to_string(),
                                    trait_name: None,
                                    is_mut_self: false,
                                    param_muts: vec![false],
                                },
                                args: lowered_args,
                            },
                            ty: Ty::Named {
                                name: "TaskHandle".to_string(),
                                args: vec![inner_ty],
                            },
                            span,
                        };
                    }
                    Ty::Named { name, .. }
                        if name == "TaskScope" && field.name == "cancel" && args.is_empty() =>
                    {
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::Method {
                                    receiver: Box::new(checked_base),
                                    method: "cancel".into(),
                                    trait_name: None,
                                    is_mut_self: false,
                                    param_muts: Vec::new(),
                                },
                                args: Vec::new(),
                            },
                            ty: Ty::Unit,
                            span,
                        };
                    }
                    Ty::Result { ok, err } if field.name == "map_err" => {
                        let ok_ty = ok.as_ref().clone();
                        let err_ty = err.as_ref().clone();
                        let fn_hint = Ty::Fn {
                            params: vec![err_ty],
                            ret: Box::new(Ty::Error),
                        };
                        let mut lowered_args = Vec::with_capacity(args.len());
                        if args.len() != 1 {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!(
                                    "Method 'map_err' expects 1 argument, found {}.",
                                    args.len()
                                ),
                                span,
                                "expected 1 mapper function argument",
                            );
                        }
                        let mut new_err = Ty::Error;
                        for (i, arg) in args.iter().enumerate() {
                            let hint = if i == 0 { Some(&fn_hint) } else { None };
                            let checked = self.check_expr(arg, hint);
                            if i == 0 {
                                match &checked.ty {
                                    Ty::Fn { ret, .. } => new_err = ret.as_ref().clone(),
                                    Ty::Error => {}
                                    other => {
                                        self.lowerer.emit_error(
                                            ErrorCode::E4001,
                                            format!("Method 'map_err' expects a function, found '{other}'."),
                                            checked.span,
                                            "expected lambda or function",
                                        );
                                    }
                                }
                            }
                            lowered_args.push(checked);
                        }
                        if lowered_args.len() == 1 && !new_err.is_error() {
                            let f = lowered_args.pop().expect("one mapper");
                            let out = Ty::Result {
                                ok: Box::new(ok_ty),
                                err: Box::new(new_err),
                            };
                            return self.expand_payload_map(
                                span,
                                checked_base,
                                &field.name,
                                f,
                                out,
                            );
                        }
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::Method {
                                    receiver: Box::new(checked_base),
                                    method: field.name.clone(),
                                    trait_name: None,
                                    is_mut_self: false,
                                    param_muts: vec![false],
                                },
                                args: lowered_args,
                            },
                            ty: Ty::Result {
                                ok: Box::new(ok_ty),
                                err: Box::new(new_err),
                            },
                            span,
                        };
                    }
                    Ty::Result { ok, err } if field.name == "map" => {
                        let ok_ty = ok.as_ref().clone();
                        let err_ty = err.as_ref().clone();
                        let fn_hint = Ty::Fn {
                            params: vec![ok_ty],
                            ret: Box::new(Ty::Error),
                        };
                        let mut lowered_args = Vec::with_capacity(args.len());
                        if args.len() != 1 {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!("Method 'map' expects 1 argument, found {}.", args.len()),
                                span,
                                "expected 1 mapper function argument",
                            );
                        }
                        let mut new_ok = Ty::Error;
                        for (i, arg) in args.iter().enumerate() {
                            let hint = if i == 0 { Some(&fn_hint) } else { None };
                            let checked = self.check_expr(arg, hint);
                            if i == 0 {
                                match &checked.ty {
                                    Ty::Fn { ret, .. } => new_ok = ret.as_ref().clone(),
                                    Ty::Error => {}
                                    other => {
                                        self.lowerer.emit_error(
                                            ErrorCode::E4001,
                                            format!(
                                                "Method 'map' expects a function, found '{other}'."
                                            ),
                                            checked.span,
                                            "expected lambda or function",
                                        );
                                    }
                                }
                            }
                            lowered_args.push(checked);
                        }
                        if lowered_args.len() == 1 && !new_ok.is_error() {
                            let f = lowered_args.pop().expect("one mapper");
                            let out = Ty::Result {
                                ok: Box::new(new_ok),
                                err: Box::new(err_ty),
                            };
                            return self.expand_payload_map(
                                span,
                                checked_base,
                                &field.name,
                                f,
                                out,
                            );
                        }
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::Method {
                                    receiver: Box::new(checked_base),
                                    method: field.name.clone(),
                                    trait_name: None,
                                    is_mut_self: false,
                                    param_muts: vec![false],
                                },
                                args: lowered_args,
                            },
                            ty: Ty::Result {
                                ok: Box::new(new_ok),
                                err: Box::new(err_ty),
                            },
                            span,
                        };
                    }
                    Ty::Optional(inner) if field.name == "map" => {
                        let inner_ty = inner.as_ref().clone();
                        let fn_hint = Ty::Fn {
                            params: vec![inner_ty],
                            ret: Box::new(Ty::Error),
                        };
                        let mut lowered_args = Vec::with_capacity(args.len());
                        if args.len() != 1 {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!("Method 'map' expects 1 argument, found {}.", args.len()),
                                span,
                                "expected 1 mapper function argument",
                            );
                        }
                        let mut new_inner = Ty::Error;
                        for (i, arg) in args.iter().enumerate() {
                            let hint = if i == 0 { Some(&fn_hint) } else { None };
                            let checked = self.check_expr(arg, hint);
                            if i == 0 {
                                match &checked.ty {
                                    Ty::Fn { ret, .. } => new_inner = ret.as_ref().clone(),
                                    Ty::Error => {}
                                    other => {
                                        self.lowerer.emit_error(
                                            ErrorCode::E4001,
                                            format!(
                                                "Method 'map' expects a function, found '{other}'."
                                            ),
                                            checked.span,
                                            "expected lambda or function",
                                        );
                                    }
                                }
                            }
                            lowered_args.push(checked);
                        }
                        if lowered_args.len() == 1 && !new_inner.is_error() {
                            let f = lowered_args.pop().expect("one mapper");
                            let out = Ty::Optional(Box::new(new_inner));
                            return self.expand_payload_map(
                                span,
                                checked_base,
                                &field.name,
                                f,
                                out,
                            );
                        }
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::Method {
                                    receiver: Box::new(checked_base),
                                    method: field.name.clone(),
                                    trait_name: None,
                                    is_mut_self: false,
                                    param_muts: vec![false],
                                },
                                args: lowered_args,
                            },
                            ty: Ty::Optional(Box::new(new_inner)),
                            span,
                        };
                    }
                    // `o.unwrap_or(d)` / `r.unwrap_or(d)` is `o ?? d`.
                    Ty::Optional(payload) | Ty::Result { ok: payload, .. }
                        if field.name == "unwrap_or" =>
                    {
                        let payload = payload.as_ref().clone();
                        if args.len() != 1 {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!(
                                    "Method 'unwrap_or' expects 1 argument, found {}.",
                                    args.len()
                                ),
                                span,
                                "expected 1 default value",
                            );
                        }
                        let hint = (!payload.is_error()).then_some(&payload);
                        let mut lowered: Vec<HirExpr> =
                            args.iter().map(|a| self.check_expr(a, hint)).collect();
                        if lowered.len() == 1 {
                            let mut default = lowered.pop().expect("one default");
                            if !payload.is_error() {
                                self.expect_assignable(
                                    &payload,
                                    &default.ty,
                                    default.span,
                                    "'unwrap_or' default",
                                );
                                coerce_optional(&mut default, &payload);
                            }
                            let ty = if payload.is_error() {
                                default.ty.clone()
                            } else {
                                payload
                            };
                            return HirExpr {
                                kind: HirExprKind::Binary {
                                    op: ast::BinaryOp::Coalesce,
                                    left: Box::new(checked_base),
                                    right: Box::new(default),
                                },
                                ty,
                                span,
                            };
                        }
                        return HirExpr {
                            kind: HirExprKind::Error,
                            ty: payload,
                            span,
                        };
                    }
                    Ty::Optional(_) | Ty::Result { .. } if !has_trait_method => {
                        let available = if matches!(checked_base.ty, Ty::Result { .. }) {
                            "map, map_err, unwrap_or"
                        } else {
                            "map, unwrap_or"
                        };
                        self.lowerer.emit_error(
                            ErrorCode::E4008,
                            format!(
                                "Unknown method '{}' on type '{}'.",
                                field.name, checked_base.ty
                            ),
                            field.span,
                            format!(
                                "available methods: {available}; use 'match', '?' or '??' to read the payload"
                            ),
                        );
                        for arg in args {
                            self.check_expr(arg, None);
                        }
                        return HirExpr {
                            kind: HirExprKind::Error,
                            ty: Ty::Error,
                            span,
                        };
                    }
                    _ => {}
                }
                let owner_name = checked_base.ty.method_owner();
                let candidates: Vec<MethodMeta> = self
                    .declared_methods(&checked_base.ty, &field.name)
                    .into_iter()
                    .cloned()
                    .collect();
                if !candidates.is_empty() {
                    let name = &owner_name;
                    // A method of the type itself comes before the methods of its traits.
                    let own = candidates.iter().find(|m| m.trait_name.is_none());
                    let declaring: BTreeSet<&str> = candidates
                        .iter()
                        .filter_map(|m| m.trait_name.as_deref())
                        .collect();
                    if own.is_none() && declaring.len() > 1 {
                        return self.report_ambiguous_method(name, field, &declaring, args, span);
                    }
                    if let Some(mmeta) = own.or(candidates.first()) {
                        if !mmeta.has_self() {
                            return self.report_receiver(name, base, field, args, span);
                        }
                        self.record_method_use(mmeta, name, field);

                        // Bind impl generic parameters from receiver type (e.g. `Box<T>` vs `Box<i64>`)
                        let mut initial_subst = HashMap::new();
                        Ty::infer_generic_bindings(
                            &mmeta.target_type,
                            &checked_base.ty,
                            &mmeta.impl_generic_params,
                            &mut initial_subst,
                        );

                        // Strip leading `self` receiver from callable argument signature
                        let mut call_sig = mmeta.sig.clone();
                        if call_sig.params.first().is_some_and(|p| p.is_self) {
                            call_sig.params.remove(0);
                        }
                        let defaults = match &mmeta.module {
                            Some(module) => mmeta.defaults_in(module),
                            None => DefaultSource::Local,
                        };

                        let (lowered_args, ret_ty, param_muts) = self.check_sig_call_args(
                            &call_sig,
                            &resolved_generic_args,
                            args,
                            span,
                            initial_subst,
                            defaults,
                            expect_ty,
                            field.span,
                        );

                        let (callee, args) = mmeta.call(checked_base, param_muts, lowered_args);
                        return HirExpr {
                            kind: HirExprKind::Call { callee, args },
                            ty: ret_ty,
                            span,
                        };
                    }
                }
                if let Ty::Named { name, .. } = &checked_base.ty {
                    // Check methods from active generic trait bounds (e.g. `x.format()` where `T: Printable`)
                    let bound_traits: BTreeSet<String> = self
                        .active_generic_bounds
                        .iter()
                        .filter(|(p, t)| {
                            p == name
                                && self.lowerer.lookup_trait_methods(t).is_some_and(|methods| {
                                    methods.iter().any(|m| m.name == field.name)
                                })
                        })
                        .map(|(_, t)| t.clone())
                        .collect();
                    if bound_traits.len() > 1 {
                        let declaring = bound_traits.iter().map(String::as_str).collect();
                        return self.report_ambiguous_method(name, field, &declaring, args, span);
                    }
                    for trait_name in bound_traits {
                        if let Some(tmethods) = self.lowerer.lookup_trait_methods(&trait_name)
                            && let Some(tmethod) = tmethods.iter().find(|m| m.name == field.name)
                        {
                            if !tmethod.params.first().is_some_and(|p| p.is_self) {
                                return self.report_receiver(name, base, field, args, span);
                            }
                            let module = trait_name.rsplit_once('.').map(|(module, _)| module);
                            self.lowerer
                                .record_definition(field.span, module, tmethod.span);
                            let (module, tr) = trait_name
                                .rsplit_once('.')
                                .map_or((None, trait_name.as_str()), |(m, t)| (Some(m), t));
                            self.lowerer.record_api_use(
                                field.span,
                                module,
                                &ApiKey::TraitMethod {
                                    tr: tr.to_string(),
                                    name: field.name.clone(),
                                },
                            );
                            let mut call_sig = tmethod.clone();
                            let is_mut_self = call_sig
                                .params
                                .first()
                                .is_some_and(|p| p.is_self && p.is_mut);
                            if call_sig.params.first().is_some_and(|p| p.is_self) {
                                call_sig.params.remove(0);
                            }
                            let mut initial_subst = HashMap::new();
                            initial_subst.insert("Self".to_string(), checked_base.ty.clone());
                            let (lowered_args, ret_ty, param_muts) = self.check_sig_call_args(
                                &call_sig,
                                &resolved_generic_args,
                                args,
                                span,
                                initial_subst,
                                DefaultSource::Local,
                                expect_ty,
                                field.span,
                            );
                            return HirExpr {
                                kind: HirExprKind::Call {
                                    callee: HirCallee::Method {
                                        receiver: Box::new(checked_base),
                                        method: field.name.clone(),
                                        trait_name: Some(trait_name),
                                        is_mut_self,
                                        param_muts,
                                    },
                                    args: lowered_args,
                                },
                                ty: ret_ty,
                                span,
                            };
                        }
                    }

                    // If it's not a callable struct field, report E4008 unknown method
                    let is_struct_fn_field = self
                        .lowerer
                        .lookup_struct_info(name)
                        .is_some_and(|(_, fs)| fs.iter().any(|f| f.name == field.name));
                    if !is_struct_fn_field && !checked_base.ty.is_error() {
                        self.lowerer.emit_error(
                            ErrorCode::E4008,
                            format!("Unknown method '{}' on type '{name}'.", field.name),
                            field.span,
                            format!("type '{name}' has no method '{}'", field.name),
                        );
                        let lowered_args = args.iter().map(|a| self.check_expr(a, None)).collect();
                        return HirExpr {
                            kind: HirExprKind::Call {
                                callee: HirCallee::Method {
                                    receiver: Box::new(checked_base),
                                    method: field.name.clone(),
                                    trait_name: None,
                                    is_mut_self: false,
                                    param_muts: Vec::new(),
                                },
                                args: lowered_args,
                            },
                            ty: Ty::Error,
                            span,
                        };
                    }
                }
            }
        }

        // Case 2: Direct named call (user function, built-in numeric cast, or print)
        if let ast::ExprKind::Ident(id) = &callee.kind {
            if let Some(target_ty) = Ty::from_primitive_name(&id.name)
                && target_ty.is_numeric()
                && self.lookup_local(&id.name).is_none()
                && !self.lowerer.fn_map.contains_key(&id.name)
            {
                // A literal above the `i64` range is a `u64`, the only type that holds it.
                let lowered_args: Vec<HirExpr> = args
                    .iter()
                    .map(|a| {
                        let hint = match &a.kind {
                            ast::ExprKind::IntLit(raw)
                                if crate::ty::int_literal_value(raw)
                                    .is_some_and(|v| v > i128::from(i64::MAX)) =>
                            {
                                Some(&Ty::U64)
                            }
                            _ => None,
                        };
                        self.check_expr(a, hint)
                    })
                    .collect();
                if lowered_args.len() != 1 {
                    self.lowerer.emit_error(
                        ErrorCode::E4003,
                        format!(
                            "Type conversion '{}' expects 1 argument, found {}.",
                            id.name,
                            lowered_args.len()
                        ),
                        span,
                        "expected 1 argument",
                    );
                } else if !lowered_args[0].ty.is_error() && !lowered_args[0].ty.is_numeric() {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "Cannot convert '{}' to numeric type '{}'; expected a numeric operand.",
                            lowered_args[0].ty, target_ty
                        ),
                        lowered_args[0].span,
                        format!("expected numeric value for '{target_ty}(...)'"),
                    );
                }
                return HirExpr {
                    kind: HirExprKind::Call {
                        callee: HirCallee::BuiltinCast(target_ty.clone()),
                        args: lowered_args,
                    },
                    ty: target_ty,
                    span,
                };
            }

            if matches!(id.name.as_str(), "print" | "println")
                && self.lookup_local(&id.name).is_none()
                && !self.lowerer.fn_map.contains_key(&id.name)
            {
                return self.check_print_call(&id.name, args, span);
            }

            if matches!(id.name.as_str(), "Ok" | "Err" | "Some")
                && self.lookup_local(&id.name).is_none()
                && !self.lowerer.fn_map.contains_key(&id.name)
            {
                if args.len() != 1 {
                    self.lowerer.emit_error(
                        ErrorCode::E4003,
                        format!(
                            "Constructor '{}' expects 1 argument, found {}.",
                            id.name,
                            args.len()
                        ),
                        span,
                        "expected 1 argument",
                    );
                }
                let inner_hint = match (id.name.as_str(), expect_ty) {
                    ("Ok", Some(Ty::Result { ok, .. })) => Some(ok.as_ref()),
                    ("Err", Some(Ty::Result { err, .. })) => Some(err.as_ref()),
                    ("Some", Some(Ty::Optional(inner))) => Some(inner.as_ref()),
                    _ => None,
                };
                let mut lowered_args = Vec::with_capacity(args.len());
                // A constructor in a comparison compares its payload as it is written.
                let compares = self.compared == Some(span);
                for (i, a) in args.iter().enumerate() {
                    if compares {
                        self.compared = Some(a.span);
                    }
                    let mut checked = self.check_expr(a, if i == 0 { inner_hint } else { None });
                    if i == 0
                        && let Some(exp) = inner_hint
                    {
                        self.expect_assignable(
                            exp,
                            &checked.ty,
                            checked.span,
                            &format!("argument to '{}'", id.name),
                        );
                        if !compares {
                            coerce_optional(&mut checked, exp);
                        }
                    }
                    lowered_args.push(checked);
                }
                let val_ty = lowered_args.first().map_or(Ty::Error, |e| e.ty.clone());
                let (builtin_callee, out_ty) = match id.name.as_str() {
                    "Ok" => {
                        let err_ty = match expect_ty {
                            Some(Ty::Result { err, .. }) => err.as_ref().clone(),
                            _ => Ty::Error,
                        };
                        (
                            HirCallee::BuiltinOk,
                            Ty::Result {
                                ok: Box::new(val_ty),
                                err: Box::new(err_ty),
                            },
                        )
                    }
                    "Err" => {
                        let ok_ty = match expect_ty {
                            Some(Ty::Result { ok, .. }) => ok.as_ref().clone(),
                            _ => Ty::Error,
                        };
                        (
                            HirCallee::BuiltinErr,
                            Ty::Result {
                                ok: Box::new(ok_ty),
                                err: Box::new(val_ty),
                            },
                        )
                    }
                    _ => (HirCallee::BuiltinSome, Ty::Optional(Box::new(val_ty))),
                };
                return HirExpr {
                    kind: HirExprKind::Call {
                        callee: builtin_callee,
                        args: lowered_args,
                    },
                    ty: out_ty,
                    span,
                };
            }

            if self.lookup_local(&id.name).is_none()
                && let Some(&fn_id) = self.lowerer.fn_map.get(&id.name)
            {
                let sig = self.lowerer.fn_sigs[fn_id.0].clone();
                self.lowerer.record_definition(id.span, None, sig.span);
                self.lowerer
                    .record_api_use(id.span, None, &ApiKey::Fn(id.name.clone()));
                let (lowered_args, ret_ty, _) = self.check_sig_call_args(
                    &sig,
                    &resolved_generic_args,
                    args,
                    span,
                    HashMap::new(),
                    DefaultSource::Local,
                    expect_ty,
                    id.span,
                );
                return HirExpr {
                    kind: HirExprKind::Call {
                        callee: HirCallee::Function(fn_id),
                        args: lowered_args,
                    },
                    ty: ret_ty,
                    span,
                };
            }
        }

        // Case 3: Indirect / function-value / enum-tuple-variant call
        let checked_callee = self.check_expr(callee, None);
        if matches!(checked_callee.kind, HirExprKind::EnumVariant { .. })
            && let Ty::Fn { params, ret } = checked_callee.ty.clone()
            && let Ty::Named {
                name: enum_name,
                args: enum_args,
            } = *ret
            && !enum_args.is_empty()
        {
            return self.check_enum_constructor_call(
                checked_callee,
                &enum_name,
                &params,
                args,
                expect_ty,
                span,
            );
        }
        let mut lowered_args = Vec::with_capacity(args.len());
        match checked_callee.ty.clone() {
            Ty::Fn { params, ret } => {
                if args.len() != params.len() {
                    self.lowerer.emit_error(
                        ErrorCode::E4003,
                        format!(
                            "Expected {} argument(s), found {}.",
                            params.len(),
                            args.len()
                        ),
                        span,
                        format!("expected {} argument(s)", params.len()),
                    );
                }
                for (i, arg) in args.iter().enumerate() {
                    let expected = params.get(i).map(Ty::param_value);
                    let mut checked = self.check_expr(arg, expected);
                    if let Some(exp) = expected {
                        self.expect_assignable(exp, &checked.ty, checked.span, "call argument");
                        coerce_optional(&mut checked, exp);
                    }
                    lowered_args.push(checked);
                }
                HirExpr {
                    kind: HirExprKind::Call {
                        callee: HirCallee::Dynamic(Box::new(checked_callee)),
                        args: lowered_args,
                    },
                    ty: *ret,
                    span,
                }
            }
            Ty::Error => {
                for arg in args {
                    lowered_args.push(self.check_expr(arg, None));
                }
                HirExpr {
                    kind: HirExprKind::Call {
                        callee: HirCallee::Dynamic(Box::new(checked_callee)),
                        args: lowered_args,
                    },
                    ty: Ty::Error,
                    span,
                }
            }
            other => {
                self.lowerer.emit_error(
                    ErrorCode::E4005,
                    format!("Expression of type '{other}' is not callable."),
                    checked_callee.span,
                    "not a function",
                );
                for arg in args {
                    lowered_args.push(self.check_expr(arg, None));
                }
                HirExpr {
                    kind: HirExprKind::Call {
                        callee: HirCallee::Dynamic(Box::new(checked_callee)),
                        args: lowered_args,
                    },
                    ty: Ty::Error,
                    span,
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_sig_call_args(
        &mut self,
        sig: &FnSig,
        explicit_generic_args: &[Ty],
        args: &[ast::Expr],
        span: ByteSpan,
        mut subst: HashMap<String, Ty>,
        defaults: DefaultSource,
        expect_ty: Option<&Ty>,
        callee_span: ByteSpan,
    ) -> (Vec<HirExpr>, Ty, Vec<bool>) {
        if sig.is_async {
            self.async_callee = Some(sig.name.clone());
        }
        if !explicit_generic_args.is_empty() {
            if explicit_generic_args.len() != sig.generic_params.len() {
                self.lowerer.emit_error(
                    ErrorCode::E4003,
                    format!(
                        "Function '{}' expects {} generic type argument(s), found {}.",
                        sig.name,
                        sig.generic_params.len(),
                        explicit_generic_args.len()
                    ),
                    span,
                    format!("expected {} type argument(s)", sig.generic_params.len()),
                );
            }
            for (g, ty) in sig.generic_params.iter().zip(explicit_generic_args.iter()) {
                subst.insert(g.clone(), ty.clone());
            }
        }

        if args.len() < sig.min_arity() || args.len() > sig.max_arity() {
            let expected_desc = if sig.min_arity() == sig.max_arity() {
                format!("{}", sig.max_arity())
            } else {
                format!("{}..={}", sig.min_arity(), sig.max_arity())
            };
            self.lowerer.diagnostics.push(
                Diagnostic::builder(
                    ErrorCode::E4003,
                    format!(
                        "Function '{}' expects {} argument(s), found {}.",
                        sig.name,
                        expected_desc,
                        args.len()
                    ),
                )
                .with_span(self.lowerer.source.diagnostic_span(
                    span,
                    SpanRole::Primary,
                    Some(format!("expected {expected_desc} argument(s)")),
                    true,
                ))
                .with_context_symbol(sig.to_context_symbol())
                .build(),
            );
        }

        // GEN-3: the type the call's context expects binds the type parameters its return type
        // mentions (`let n: Node<Msg> = text("x")`). These bindings guide the argument hints, so
        // they reach nested calls (`column([text("a")])`), and fill the parameters the
        // arguments leave open; a parameter an argument binds keeps the argument's type.
        let mut expected_subst: HashMap<String, Ty> = HashMap::new();
        if let Some(expected) = expect_ty
            && !sig.generic_params.is_empty()
            && !expected.contains_error()
        {
            let open: Vec<String> = sig
                .generic_params
                .iter()
                .filter(|g| !subst.contains_key(*g))
                .cloned()
                .collect();
            // A `T?` slot also accepts a plain `T` (P13).
            let expected = match (expected, &sig.return_type) {
                (Ty::Optional(inner), ret) if !matches!(ret, Ty::Optional(_)) => inner.as_ref(),
                _ => expected,
            };
            Ty::infer_generic_bindings(&sig.return_type, expected, &open, &mut expected_subst);
        }

        let errors_before = self.error_count();
        let mut lowered_args = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let raw_param_ty = sig.params.get(i).map(|p| &p.ty);
            let hint_ty = raw_param_ty.and_then(|pt| {
                let mut hint_subst = expected_subst.clone();
                hint_subst.extend(subst.iter().map(|(k, v)| (k.clone(), v.clone())));
                let s = pt.substitute(&hint_subst);
                if s.named_type_name()
                    .is_some_and(|n| sig.generic_params.iter().any(|g| g == n))
                {
                    None
                } else {
                    // Generic parameters the earlier arguments have not bound yet (`T` in `[T]`,
                    // `U` in `fn(i64) -> U`) become wildcards, so the argument is checked by its
                    // own type and then binds them below.
                    let unbound: Vec<String> = sig
                        .generic_params
                        .iter()
                        .filter(|g| !hint_subst.contains_key(*g))
                        .cloned()
                        .collect();
                    Some(s.erase_params(&unbound))
                }
            });
            let mut checked = self.check_expr(arg, hint_ty.as_ref());
            if let Some(raw_pt) = raw_param_ty {
                if !sig.generic_params.is_empty() {
                    Ty::infer_generic_bindings(
                        raw_pt,
                        &checked.ty,
                        &sig.generic_params,
                        &mut subst,
                    );
                }
                let expected_ty = raw_pt.substitute(&subst);
                self.expect_assignable(
                    &expected_ty,
                    &checked.ty,
                    checked.span,
                    &format!("argument {} to '{}'", i + 1, sig.name),
                );
                coerce_optional(&mut checked, &expected_ty);
            }
            lowered_args.push(checked);
        }

        for (param, ty) in expected_subst {
            subst.entry(param).or_insert(ty);
        }
        // The reported parameters become error types, so uses of the result do not report again.
        // An argument that failed to check was reported already, so its open parameters are not.
        let args_ok = self.error_count() == errors_before;
        for param in self.report_uninferred_params(sig, &subst, args_ok, callee_span) {
            subst.insert(param, Ty::Error);
        }

        // Omitted trailing arguments take the declared parameter default, checked here so the
        // call carries every argument into MIR and code generation.
        if args.len() >= sig.min_arity() {
            for param in sig.params.iter().skip(args.len()) {
                // Another module's default runs in that module, through the function it exports.
                if let DefaultSource::Imported { module, owner } = &defaults {
                    lowered_args.push(default_thunk_call(
                        module,
                        format!("{owner}$default${}", param.name),
                        param.ty.substitute(&subst),
                        span,
                    ));
                    continue;
                }
                let Some(default) = self
                    .lowerer
                    .param_defaults
                    .get(&(sig.name.clone(), param.span))
                    .cloned()
                else {
                    self.lowerer.emit_error(
                        ErrorCode::E4003,
                        format!(
                            "Pass '{}' explicitly because its default is unavailable here.",
                            param.name
                        ),
                        span,
                        "missing argument",
                    );
                    break;
                };
                lowered_args.push(self.check_param_default(&default, &param.ty.substitute(&subst)));
            }
        }

        // Verify generic trait bounds (`E4014: trait_bound_unsatisfied`)
        for (param_name, req_trait) in &sig.generic_bounds {
            // P10: another module's bound names its trait as that module does (`Named`); the
            // implementations this module sees record it qualified (`lib.Named`).
            let qualified;
            let req_trait = match &defaults {
                DefaultSource::Imported { module, .. }
                    if !req_trait.contains('.')
                        && !std_json::is_trait(req_trait)
                        && self
                            .lowerer
                            .lookup_trait_methods(&format!("{module}.{req_trait}"))
                            .is_some() =>
                {
                    qualified = format!("{module}.{req_trait}");
                    &qualified
                }
                _ => req_trait,
            };
            let Some(concrete_ty) = subst.get(param_name).filter(|ty| !ty.is_error()) else {
                continue;
            };
            if self.satisfies_bound(concrete_ty, req_trait) {
                // The callee converts the value, but this call chooses its type (RFC-0028).
                if let Some(path) = self.private_bound_field(concrete_ty, req_trait) {
                    self.report_private_json_field(concrete_ty, &path, span);
                }
            } else {
                self.lowerer.emit_error(
                        ErrorCode::E4014,
                        format!(
                            "Type '{concrete_ty}' does not implement trait '{req_trait}' required by generic parameter '{param_name}' of '{}'.",
                            sig.name
                        ),
                        span,
                        format!("'{concrete_ty}' does not implement '{req_trait}'"),
                    );
            }
        }

        let ret_ty = sig.return_type.substitute(&subst);
        let param_muts = sig.params.iter().map(|p| p.is_mut).collect();
        (lowered_args, ret_ty, param_muts)
    }

    /// The path of a field that the JSON conversion behind `req_trait` reaches in `ty` and this
    /// module cannot access. An `impl` whose own bounds need JSON is followed.
    fn private_bound_field(&self, ty: &Ty, req_trait: &str) -> Option<String> {
        if std_json::is_trait(req_trait) {
            return self.private_json_field(ty, &mut Vec::new());
        }
        let impls = self.lowerer.trait_impls.iter();
        impls
            .filter(|imp| imp.trait_name == req_trait && !imp.generic_bounds.is_empty())
            .find_map(|imp| {
                let args = Ty::match_target(&imp.target_type, &imp.generic_params, ty)?;
                imp.generic_bounds
                    .iter()
                    .find_map(|(param, bound)| self.private_bound_field(args.get(param)?, bound))
            })
    }

    /// Whether `ty` implements `req_trait`, or is a type parameter with that bound.
    fn satisfies_bound(&self, ty: &Ty, req_trait: &str) -> bool {
        if std_json::is_trait(req_trait) {
            return self.supports_json(ty, req_trait, &mut Vec::new());
        }
        self.active_generic_bounds
            .iter()
            .any(|(param, bound)| ty.named_type_name() == Some(param) && bound == req_trait)
            || self.lowerer.trait_impls.iter().any(|imp| {
                imp.trait_name == req_trait
                    && Ty::match_target(&imp.target_type, &imp.generic_params, ty).is_some_and(
                        |args| {
                            imp.generic_bounds.iter().all(|(param, bound)| {
                                args.get(param)
                                    .is_none_or(|arg| self.satisfies_bound(arg, bound))
                            })
                        },
                    )
            })
    }

    /// GEN-4: a type parameter of the return type that neither the arguments nor the expected
    /// type determine is reported by name, with a patch that writes the type arguments.
    fn report_uninferred_params(
        &mut self,
        sig: &FnSig,
        subst: &HashMap<String, Ty>,
        args_ok: bool,
        callee_span: ByteSpan,
    ) -> Vec<String> {
        let open: Vec<String> = sig
            .generic_params
            .iter()
            .filter(|g| !subst.contains_key(*g) && sig.return_type.mentions_param(g))
            .cloned()
            .collect();
        if open.is_empty() || !args_ok {
            return open;
        }
        let names = open
            .iter()
            .map(|g| format!("'{g}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let written = sig
            .generic_params
            .iter()
            .map(|g| subst.get(g).map_or_else(|| g.clone(), Ty::to_string))
            .collect::<Vec<_>>()
            .join(", ");
        let source = self.lowerer.source;
        let callee = source.slice(callee_span).trim().to_string();
        let mut builder = Diagnostic::builder(
            ErrorCode::E4001,
            format!(
                "Cannot infer type parameter {names} of '{}' from the arguments or the expected type.",
                sig.name
            ),
        )
        .with_span(source.diagnostic_span(
            callee_span,
            SpanRole::Primary,
            Some(format!("write the type arguments: '{callee}<{written}>'")),
            true,
        ));
        if !callee.is_empty() {
            builder = builder.with_patch(avocet_diag::Patch {
                patch_id: "p1".to_string(),
                title: format!("Write the type arguments of '{}'", sig.name),
                strategy: "explicit_type_arguments".to_string(),
                confidence: 0.6,
                safe_auto_apply: false,
                hint: Some(format!(
                    "Replace {names} with the type the call should produce, or give the result an annotated type such as 'let x: T = ...'."
                )),
                edits: vec![source.text_edit(callee_span, format!("{callee}<{written}>"))],
            });
        }
        self.lowerer.diagnostics.push(builder.build());
        open
    }

    /// `Node.Text("x")` with nothing that binds `M`: the value would have type
    /// `Node<<error>>`, so the parameter is reported by name.
    fn report_uninferred_type_params(
        &mut self,
        type_name: &str,
        generics: &[String],
        bindings: &HashMap<String, Ty>,
        span: ByteSpan,
    ) {
        let open: Vec<&String> = generics
            .iter()
            .filter(|g| !bindings.contains_key(*g))
            .collect();
        if open.is_empty() {
            return;
        }
        let names = open
            .iter()
            .map(|g| format!("'{g}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let local = type_name.rsplit('.').next().unwrap_or(type_name);
        let written = generics
            .iter()
            .map(|g| bindings.get(g).map_or_else(|| g.clone(), Ty::to_string))
            .collect::<Vec<_>>()
            .join(", ");
        self.lowerer.emit_error(
            ErrorCode::E4001,
            format!(
                "Cannot infer type parameter {names} of '{local}' from the arguments or the expected type."
            ),
            span,
            format!("give the value an annotated type such as 'let x: {local}<{written}> = ...'"),
        );
    }

    fn error_count(&self) -> usize {
        self.lowerer
            .diagnostics
            .iter()
            .filter(|d| d.severity == avocet_diag::Severity::Error)
            .count()
    }

    fn check_param_default(&mut self, expr: &ast::Expr, expected: &Ty) -> HirExpr {
        self.check_default(expr, expected, "default argument")
    }

    /// Checks a declared default in its module's scope. `what` names it in a type mismatch the
    /// same way at its declaration and wherever it fills an omitted value, so it reports once.
    fn check_default(&mut self, expr: &ast::Expr, expected: &Ty, what: &str) -> HirExpr {
        if self.active_defaults.contains(&expr.span) {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                "A default argument cannot recursively expand itself.",
                expr.span,
                "recursive default argument",
            );
            return HirExpr {
                kind: HirExprKind::Error,
                ty: Ty::Error,
                span: expr.span,
            };
        }
        // Defaults resolve module names, even when a caller shadows them with locals.
        let scopes = std::mem::take(&mut self.scopes);
        let local_consts = std::mem::take(&mut self.local_consts);
        let async_depth = std::mem::take(&mut self.async_depth);
        let ensures_result = std::mem::take(&mut self.ensures_result);
        self.active_defaults.push(expr.span);
        self.push_scope();
        let mut checked = self.check_expr(expr, Some(expected));
        self.expect_assignable(expected, &checked.ty, checked.span, what);
        coerce_optional(&mut checked, expected);
        self.active_defaults.pop();
        self.scopes = scopes;
        self.local_consts = local_consts;
        self.async_depth = async_depth;
        self.ensures_result = ensures_result;
        checked
    }

    /// The signature of the generic function `base` names: a function of this module or a
    /// public one of an imported module (`ui.text`).
    fn generic_fn_sig(&self, base: &ast::Expr) -> Option<FnSig> {
        match &base.kind {
            ast::ExprKind::Ident(id) if self.lookup_local(&id.name).is_none() => {
                let fn_id = self.lowerer.fn_map.get(&id.name)?;
                Some(self.lowerer.fn_sigs[fn_id.0].clone())
            }
            ast::ExprKind::Field { base, field } => {
                let ast::ExprKind::Ident(module) = &base.kind else {
                    return None;
                };
                if self.lookup_local(&module.name).is_some() {
                    return None;
                }
                let (mod_path, _) = self.lowerer.import_aliases.get(&module.name)?;
                let export = self.lowerer.registry?.get(mod_path)?;
                export
                    .functions
                    .get(&field.name)
                    .map(|(_, sig)| sig.clone())
            }
            _ => None,
        }
    }

    /// `ident<i64>` as a value: the lambda `|a0, ...| ident<i64>(a0, ...)`, whose parameter
    /// types are the function's with the type arguments substituted. Calling it checks
    /// visibility and bounds as a direct call does.
    fn check_instantiate(
        &mut self,
        base: &ast::Expr,
        generic_args: &[ast::TypeExpr],
        span: ByteSpan,
    ) -> HirExpr {
        let error = HirExpr {
            kind: HirExprKind::Error,
            ty: Ty::Error,
            span,
        };
        let Some(sig) = self.generic_fn_sig(base) else {
            if let Some((name, variant)) = self.enum_variant_ref(base) {
                return self.check_variant_instance(base, &name, &variant, generic_args, span);
            }
            self.lowerer.emit_error(
                ErrorCode::E4001,
                "Only a generic function can take type arguments as a value.".to_string(),
                base.span,
                "expected the name of a generic function",
            );
            return error;
        };
        if sig.generic_params.len() != generic_args.len() {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                format!(
                    "Expected {} type argument(s), found {}.",
                    sig.generic_params.len(),
                    generic_args.len()
                ),
                span,
                format!("expected {} type argument(s)", sig.generic_params.len()),
            );
            return error;
        }
        let subst: HashMap<String, Ty> = sig
            .generic_params
            .iter()
            .cloned()
            .zip(generic_args.iter().map(|t| self.lowerer.resolve_type(t)))
            .collect();
        let fn_ty = sig.value_ty().substitute(&subst);
        self.instantiated_call(base, generic_args, sig.params.len(), &fn_ty, span)
    }

    /// The enum and variant that `base` names, `Slot.Empty` or `shapes.Slot.Empty`.
    fn enum_variant_ref(&self, base: &ast::Expr) -> Option<(String, EnumVariantMetaKind)> {
        let ast::ExprKind::Field { base, field } = &base.kind else {
            return None;
        };
        match &base.kind {
            ast::ExprKind::Ident(id) if self.lookup_local(&id.name).is_none() => {
                let meta = &self.lowerer.enums[self.lowerer.enum_map.get(&id.name)?.0];
                let variant = meta.variants.iter().find(|v| v.name == field.name)?;
                Some((meta.name.clone(), variant.kind.clone()))
            }
            ast::ExprKind::Field {
                base: module,
                field: name,
            } => {
                let ast::ExprKind::Ident(alias) = &module.kind else {
                    return None;
                };
                if self.lookup_local(&alias.name).is_some() {
                    return None;
                }
                let (module, _) = self.lowerer.import_aliases.get(&alias.name)?;
                let (_, def) = self.lowerer.registry?.get(module)?.enums.get(&name.name)?;
                let variant = def.variants.iter().find(|v| v.name == field.name)?;
                let kind = match &variant.kind {
                    HirEnumVariantKind::Tuple(params) => EnumVariantMetaKind::Tuple(params.clone()),
                    // A struct variant is reported where the variant itself is checked.
                    _ => EnumVariantMetaKind::Unit,
                };
                Some((format!("{module}.{}", def.name), kind))
            }
            _ => None,
        }
    }

    /// `Slot.Empty<i64>` is a value of `Slot<i64>`, and `Slot.Full<i64>` a function value.
    fn check_variant_instance(
        &mut self,
        base: &ast::Expr,
        enum_name: &str,
        variant: &EnumVariantMetaKind,
        generic_args: &[ast::TypeExpr],
        span: ByteSpan,
    ) -> HirExpr {
        let generics = self.enum_generic_params(enum_name);
        if generics.len() != generic_args.len() {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                format!(
                    "Expected {} type argument(s), found {}.",
                    generics.len(),
                    generic_args.len()
                ),
                span,
                format!("expected {} type argument(s)", generics.len()),
            );
            return HirExpr {
                kind: HirExprKind::Error,
                ty: Ty::Error,
                span,
            };
        }
        let args: Vec<Ty> = generic_args
            .iter()
            .map(|t| self.lowerer.resolve_type(t))
            .collect();
        let instance = Ty::Named {
            name: enum_name.to_string(),
            args: args.clone(),
        };
        let EnumVariantMetaKind::Tuple(params) = variant else {
            return self.check_expr(base, Some(&instance));
        };
        let subst: HashMap<String, Ty> = generics.into_iter().zip(args).collect();
        let fn_ty = Ty::Fn {
            params: params.iter().map(|p| p.substitute(&subst)).collect(),
            ret: Box::new(instance),
        };
        self.instantiated_call(base, generic_args, params.len(), &fn_ty, span)
    }

    /// The lambda `|$0, ...| base<generic_args>($0, ...)` of type `fn_ty`.
    fn instantiated_call(
        &mut self,
        base: &ast::Expr,
        generic_args: &[ast::TypeExpr],
        arity: usize,
        fn_ty: &Ty,
        span: ByteSpan,
    ) -> HirExpr {
        // `$` keeps the parameter names apart from every name a program can spell.
        let names: Vec<ast::Ident> = (0..arity)
            .map(|i| ast::Ident {
                name: format!("${i}"),
                span,
            })
            .collect();
        let params: Vec<ast::LambdaParam> = names
            .iter()
            .map(|name| ast::LambdaParam {
                name: name.clone(),
                is_mut: false,
                ty: None,
                span,
            })
            .collect();
        let body = ast::Expr {
            kind: ast::ExprKind::Call {
                callee: Box::new(base.clone()),
                generic_args: generic_args.to_vec(),
                args: names
                    .into_iter()
                    .map(|name| ast::Expr {
                        kind: ast::ExprKind::Ident(name),
                        span,
                    })
                    .collect(),
            },
            span,
        };
        self.check_lambda(&params, &body, Some(fn_ty), span)
    }

    fn check_lambda(
        &mut self,
        params: &[ast::LambdaParam],
        body: &ast::Expr,
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HirExpr {
        let (exp_params, exp_ret) = match expect_ty {
            Some(Ty::Fn { params, ret }) => (Some(params.as_slice()), Some(ret.as_ref())),
            _ => (None, None),
        };

        self.push_scope();
        let mut hir_params = Vec::with_capacity(params.len());
        let mut param_tys = Vec::with_capacity(params.len());

        for (i, p) in params.iter().enumerate() {
            let expected = exp_params.and_then(|ps| ps.get(i));
            // Without a type, the parameter has the expected one, with its `mut`.
            let (ty, is_mut) = match (&p.ty, expected) {
                (Some(t), _) => (self.lowerer.resolve_type(t), p.is_mut),
                (None, Some(ep)) => (ep.param_value().clone(), matches!(ep, Ty::Mut(_))),
                (None, None) => (Ty::Error, false),
            };
            // Called with a value, the closure changes its own copy (ADR-0011).
            let by_ref = is_mut && expected.is_none_or(|ep| matches!(ep, Ty::Mut(_)));
            let local_id = self.add_local(
                p.name.name.clone(),
                is_mut,
                ty.clone(),
                p.span,
                BindingOrigin::Param {
                    insert_mut_at: p.ty.as_ref().map_or(p.name.span.start, |t| t.span.start),
                },
            );
            param_tys.push(Ty::of_param(ty.clone(), by_ref));
            hir_params.push(HirLambdaParam {
                local_id,
                name: p.name.name.clone(),
                is_mut: by_ref,
                ty,
                span: p.span,
            });
        }

        let mut checked_body =
            self.check_returning_body(exp_ret, |this, expected| this.check_expr(body, expected));
        if let Some(ret) = exp_ret
            && ret.is_assignable_from(&checked_body.ty)
        {
            coerce_optional(&mut checked_body, ret);
        }
        self.pop_scope();

        let ret_ty = checked_body.ty.clone();
        HirExpr {
            kind: HirExprKind::Lambda {
                params: hir_params,
                body: Box::new(checked_body),
            },
            ty: Ty::Fn {
                params: param_tys,
                ret: Box::new(ret_ty),
            },
            span,
        }
    }

    fn check_match(
        &mut self,
        scrutinee: &ast::Expr,
        arms: &[ast::MatchArm],
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HirExpr {
        let checked_scrutinee = self.check_expr(scrutinee, None);
        let scrut_ty = checked_scrutinee.ty.clone();

        let mut hir_arms = Vec::with_capacity(arms.len());
        let mut inferred_ty: Option<Ty> = expect_ty.cloned();

        for arm in arms {
            self.push_scope();
            let pattern = self.check_pattern(&arm.pattern, &scrut_ty);
            let guard = arm.guard.as_ref().map(|g| {
                let checked = self.check_expr(g, Some(&Ty::Bool));
                self.expect_assignable(&Ty::Bool, &checked.ty, checked.span, "match guard");
                checked
            });
            let body = self.check_expr(&arm.body, inferred_ty.as_ref());
            if let Some(exp) = &inferred_ty {
                if *exp != Ty::Unit && body.ty != Ty::Unit && !expr_always_returns(&body) {
                    if let Some(unified) = unify_branch_types(exp, &body.ty) {
                        inferred_ty = Some(unified);
                    } else {
                        self.expect_assignable(exp, &body.ty, body.span, "match arm");
                    }
                }
            } else if !body.ty.is_error() && !expr_always_returns(&body) {
                inferred_ty = Some(body.ty.clone());
            }
            self.pop_scope();

            hir_arms.push(HirMatchArm {
                pattern,
                guard,
                body,
                span: arm.span,
            });
        }

        let ty = inferred_ty.unwrap_or(Ty::Unit);
        for arm in &mut hir_arms {
            refine_branch_ty(&mut arm.body, &ty);
        }
        for arm in &hir_arms {
            self.learn_branch_locals(&arm.body, &ty);
        }

        // Run match exhaustiveness (`E4012` + auto-fix patch) and reachability (`W4013`) checks.
        let mut exhaust_diags = Vec::new();
        check_match_exhaustiveness(
            self.lowerer.source,
            &scrut_ty,
            &ty,
            span,
            &hir_arms,
            |enum_name| self.lowerer.lookup_enum_shape(enum_name),
            &mut exhaust_diags,
        );
        self.lowerer.diagnostics.extend(exhaust_diags);

        HirExpr {
            kind: HirExprKind::Match {
                scrutinee: Box::new(checked_scrutinee),
                arms: hir_arms,
            },
            ty,
            span,
        }
    }

    fn check_pattern(&mut self, pat: &ast::Pattern, expected: &Ty) -> HirPattern {
        match &pat.kind {
            ast::PatternKind::Wildcard => HirPattern {
                kind: HirPatternKind::Wildcard,
                ty: expected.clone(),
                span: pat.span,
            },
            ast::PatternKind::IntLit(v) => {
                let lit_ty = if expected.is_int() {
                    expected.clone()
                } else {
                    Ty::I64
                };
                self.expect_assignable(expected, &lit_ty, pat.span, "integer pattern");
                self.check_int_literal_range(v, &lit_ty, pat.span);
                HirPattern {
                    kind: HirPatternKind::IntLit(v.clone()),
                    ty: lit_ty,
                    span: pat.span,
                }
            }
            ast::PatternKind::FloatLit(v) => {
                let lit_ty = if expected.is_float() {
                    expected.clone()
                } else {
                    Ty::F64
                };
                self.expect_assignable(expected, &lit_ty, pat.span, "float pattern");
                HirPattern {
                    kind: HirPatternKind::FloatLit(v.clone()),
                    ty: lit_ty,
                    span: pat.span,
                }
            }
            ast::PatternKind::StringLit(v) => {
                self.expect_assignable(expected, &Ty::Str, pat.span, "string pattern");
                HirPattern {
                    kind: HirPatternKind::StringLit(v.clone()),
                    ty: Ty::Str,
                    span: pat.span,
                }
            }
            ast::PatternKind::BoolLit(b) => {
                self.expect_assignable(expected, &Ty::Bool, pat.span, "boolean pattern");
                HirPattern {
                    kind: HirPatternKind::BoolLit(*b),
                    ty: Ty::Bool,
                    span: pat.span,
                }
            }
            ast::PatternKind::NoneLit => {
                if !matches!(expected, Ty::Optional(_) | Ty::Error) {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!(
                            "Pattern 'none' only matches optional types ('T?'), found '{expected}'."
                        ),
                        pat.span,
                        format!("expected optional type, found '{expected}'"),
                    );
                }
                HirPattern {
                    kind: HirPatternKind::NoneLit,
                    ty: expected.clone(),
                    span: pat.span,
                }
            }
            ast::PatternKind::Ident(id) => {
                let local_id = self.add_local(
                    id.name.clone(),
                    false,
                    expected.clone(),
                    id.span,
                    BindingOrigin::Let {
                        insert_mut_at: id.span.start,
                    },
                );
                HirPattern {
                    kind: HirPatternKind::Binding(local_id),
                    ty: expected.clone(),
                    span: pat.span,
                }
            }
            ast::PatternKind::Tuple(elems) => {
                let mut lowered = Vec::with_capacity(elems.len());
                match expected {
                    Ty::Tuple(exp_tys) => {
                        if elems.len() != exp_tys.len() {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!(
                                    "Tuple pattern has {} element(s), but scrutinee tuple has {}.",
                                    elems.len(),
                                    exp_tys.len()
                                ),
                                pat.span,
                                format!("expected {} tuple pattern element(s)", exp_tys.len()),
                            );
                        }
                        for (i, p) in elems.iter().enumerate() {
                            let ety = exp_tys.get(i).cloned().unwrap_or(Ty::Error);
                            lowered.push(self.check_pattern(p, &ety));
                        }
                    }
                    Ty::Error => {
                        for p in elems {
                            lowered.push(self.check_pattern(p, &Ty::Error));
                        }
                    }
                    other => {
                        self.lowerer.emit_error(
                            ErrorCode::E4001,
                            format!("Cannot match tuple pattern against type '{other}'."),
                            pat.span,
                            format!("expected tuple type, found '{other}'"),
                        );
                        for p in elems {
                            lowered.push(self.check_pattern(p, &Ty::Error));
                        }
                    }
                }
                HirPattern {
                    kind: HirPatternKind::Tuple(lowered),
                    ty: expected.clone(),
                    span: pat.span,
                }
            }
            ast::PatternKind::Variant { path, args } => {
                // Built-in `Ok(p)`, `Err(p)`, `Some(p)`
                if path.segments.len() == 1
                    && matches!(path.segments[0].name.as_str(), "Ok" | "Err" | "Some")
                {
                    let ctor = path.segments[0].name.as_str();
                    if args.len() != 1 {
                        self.lowerer.emit_error(
                            ErrorCode::E4003,
                            format!(
                                "Pattern '{ctor}(...)' expects 1 sub-pattern, found {}.",
                                args.len()
                            ),
                            pat.span,
                            "expected 1 pattern argument",
                        );
                    }
                    let inner_ty = match (ctor, expected) {
                        ("Ok", Ty::Result { ok, .. }) => ok.as_ref().clone(),
                        ("Err", Ty::Result { err, .. }) => err.as_ref().clone(),
                        ("Some", Ty::Optional(inner)) => inner.as_ref().clone(),
                        (_, Ty::Error) => Ty::Error,
                        _ => {
                            self.lowerer.emit_error(
                                ErrorCode::E4001,
                                format!(
                                    "Pattern '{ctor}(...)' does not match scrutinee type '{expected}'."
                                ),
                                pat.span,
                                format!("incompatible with '{expected}'"),
                            );
                            Ty::Error
                        }
                    };
                    let inner_pat = if let Some(first) = args.first() {
                        self.check_pattern(first, &inner_ty)
                    } else {
                        HirPattern {
                            kind: HirPatternKind::Error,
                            ty: inner_ty,
                            span: pat.span,
                        }
                    };
                    let kind = match ctor {
                        "Ok" => HirPatternKind::Ok(Box::new(inner_pat)),
                        "Err" => HirPatternKind::Err(Box::new(inner_pat)),
                        _ => HirPatternKind::Some(Box::new(inner_pat)),
                    };
                    return HirPattern {
                        kind,
                        ty: expected.clone(),
                        span: pat.span,
                    };
                }

                // Enum variant pattern: `Enum.Variant` / `Enum.Variant(p1, ...)` / `mod.Enum.Variant(...)`
                let Some((enum_id, enum_name, var_name, vkind)) =
                    self.resolve_enum_variant_pattern(path, pat.span)
                else {
                    return HirPattern {
                        kind: HirPatternKind::Error,
                        ty: Ty::Error,
                        span: pat.span,
                    };
                };

                let (enum_ty, subst) = self.enum_instance(&enum_name, Some(expected), false);
                let vkind = vkind.substitute(&subst);
                self.expect_assignable(expected, &enum_ty, pat.span, "enum variant pattern");

                let lowered_args = match vkind {
                    EnumVariantMetaKind::Unit => {
                        if !args.is_empty() {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!(
                                    "Unit variant '{enum_name}.{var_name}' takes no pattern arguments."
                                ),
                                pat.span,
                                "unexpected pattern arguments",
                            );
                        }
                        Vec::new()
                    }
                    EnumVariantMetaKind::Tuple(param_tys) => {
                        if args.len() != param_tys.len() {
                            self.lowerer.emit_error(
                                ErrorCode::E4003,
                                format!(
                                    "Variant '{enum_name}.{var_name}' expects {} pattern argument(s), found {}.",
                                    param_tys.len(),
                                    args.len()
                                ),
                                pat.span,
                                format!("expected {} pattern argument(s)", param_tys.len()),
                            );
                        }
                        args.iter()
                            .enumerate()
                            .map(|(i, p)| {
                                let pty = param_tys.get(i).cloned().unwrap_or(Ty::Error);
                                self.check_pattern(p, &pty)
                            })
                            .collect()
                    }
                    EnumVariantMetaKind::Struct(_) => {
                        self.lowerer.emit_error(
                            ErrorCode::E4001,
                            format!(
                                "Struct variant '{enum_name}.{var_name}' must be matched with '{{ ... }}' field patterns."
                            ),
                            pat.span,
                            "expected '{ field, ... }' pattern",
                        );
                        Vec::new()
                    }
                };

                HirPattern {
                    kind: HirPatternKind::EnumVariant {
                        enum_id,
                        enum_name,
                        variant: var_name,
                        args: lowered_args,
                    },
                    ty: enum_ty,
                    span: pat.span,
                }
            }
            ast::PatternKind::Struct { path, fields } => {
                let Some((enum_id, enum_name, var_name, vkind)) =
                    self.resolve_enum_variant_pattern(path, pat.span)
                else {
                    return HirPattern {
                        kind: HirPatternKind::Error,
                        ty: Ty::Error,
                        span: pat.span,
                    };
                };

                let (enum_ty, subst) = self.enum_instance(&enum_name, Some(expected), false);
                let vkind = vkind.substitute(&subst);
                self.expect_assignable(expected, &enum_ty, pat.span, "struct variant pattern");

                let EnumVariantMetaKind::Struct(sfields) = vkind else {
                    self.lowerer.emit_error(
                        ErrorCode::E4001,
                        format!("Variant '{enum_name}.{var_name}' is not a struct variant."),
                        pat.span,
                        "expected tuple or unit variant pattern",
                    );
                    return HirPattern {
                        kind: HirPatternKind::Error,
                        ty: enum_ty,
                        span: pat.span,
                    };
                };

                let mut lowered_fields = Vec::with_capacity(fields.len());
                for fp in fields {
                    let fty = if let Some(fmeta) = sfields.iter().find(|f| f.name == fp.name.name) {
                        fmeta.ty.clone()
                    } else {
                        self.lowerer.emit_error(
                            ErrorCode::E4008,
                            format!(
                                "Unknown field '{}' on variant '{enum_name}.{var_name}'.",
                                fp.name.name
                            ),
                            fp.name.span,
                            format!("no field '{}' on variant '{}'", fp.name.name, var_name),
                        );
                        Ty::Error
                    };
                    let sub_pat = if let Some(inner) = &fp.pattern {
                        self.check_pattern(inner, &fty)
                    } else {
                        let local_id = self.add_local(
                            fp.name.name.clone(),
                            false,
                            fty.clone(),
                            fp.name.span,
                            BindingOrigin::Let {
                                insert_mut_at: fp.name.span.start,
                            },
                        );
                        HirPattern {
                            kind: HirPatternKind::Binding(local_id),
                            ty: fty,
                            span: fp.name.span,
                        }
                    };
                    lowered_fields.push((fp.name.name.clone(), sub_pat));
                }

                HirPattern {
                    kind: HirPatternKind::StructVariant {
                        enum_id,
                        enum_name,
                        variant: var_name,
                        fields: lowered_fields,
                    },
                    ty: enum_ty,
                    span: pat.span,
                }
            }
            ast::PatternKind::Error => HirPattern {
                kind: HirPatternKind::Error,
                ty: Ty::Error,
                span: pat.span,
            },
        }
    }

    /// The generic parameters of enum `name`: a local enum or an imported `mod.Enum`.
    fn enum_generic_params(&self, name: &str) -> Vec<String> {
        if let Some(&id) = self.lowerer.enum_map.get(name) {
            return self.lowerer.enums[id.0].generic_params.clone();
        }
        if let Some((mod_path, enum_name)) = name.rsplit_once('.')
            && let Some(export) = self.lowerer.registry.and_then(|r| r.get(mod_path))
            && let Some((_, he)) = export.enums.get(enum_name)
        {
            return he.generic_params.clone();
        }
        Vec::new()
    }

    /// The instance of enum `name` that `expected` names (`Maybe<i64>` for `Maybe`), with the
    /// binding of each generic parameter. A parameter `expected` leaves open stays a
    /// placeholder named after it when `open_as_param`, for constructor arguments to bind
    /// (see `check_enum_constructor_call`), and is `Ty::Error` otherwise.
    fn enum_instance(
        &self,
        name: &str,
        expected: Option<&Ty>,
        open_as_param: bool,
    ) -> (Ty, HashMap<String, Ty>) {
        let generics = self.enum_generic_params(name);
        let expected = match expected {
            Some(Ty::Optional(inner)) => Some(inner.as_ref()),
            other => other,
        };
        let args: Vec<Ty> = match expected {
            Some(Ty::Named { name: n, args }) if n == name && args.len() == generics.len() => {
                args.clone()
            }
            _ => generics
                .iter()
                .map(|g| {
                    if open_as_param {
                        Ty::Named {
                            name: g.clone(),
                            args: Vec::new(),
                        }
                    } else {
                        Ty::Error
                    }
                })
                .collect(),
        };
        let subst = generics.into_iter().zip(args.iter().cloned()).collect();
        (
            Ty::Named {
                name: name.to_string(),
                args,
            },
            subst,
        )
    }

    /// `Maybe.Just(5)`: a tuple-variant constructor of a generic enum. Its arguments bind the
    /// enum's type parameters, after those of the expected type (`let m: Maybe<i64> = …`), so
    /// the value has type `Maybe<i64>` rather than the bare `Maybe`.
    fn check_enum_constructor_call(
        &mut self,
        mut callee: HirExpr,
        enum_name: &str,
        params: &[Ty],
        args: &[ast::Expr],
        expect_ty: Option<&Ty>,
        span: ByteSpan,
    ) -> HirExpr {
        let generics = self.enum_generic_params(enum_name);
        let mut bindings = self.seed_generic_args(enum_name, &generics, &[], expect_ty, span);
        if args.len() != params.len() {
            self.lowerer.emit_error(
                ErrorCode::E4003,
                format!(
                    "Expected {} argument(s), found {}.",
                    params.len(),
                    args.len()
                ),
                span,
                format!("expected {} argument(s)", params.len()),
            );
        }
        let errors_before = self.error_count();
        let mut lowered = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let Some(param) = params.get(i) else {
                lowered.push(self.check_expr(arg, None));
                continue;
            };
            let hint = param.substitute(&bindings);
            let open = hint
                .named_type_name()
                .is_some_and(|n| generics.iter().any(|g| g == n));
            let checked = self.check_expr(arg, (!open).then_some(&hint));
            Ty::infer_generic_bindings(param, &checked.ty, &generics, &mut bindings);
            let expected = param.substitute(&bindings);
            self.expect_assignable(&expected, &checked.ty, checked.span, "call argument");
            let mut checked = checked;
            coerce_optional(&mut checked, &expected);
            lowered.push(checked);
        }
        if self.error_count() == errors_before {
            self.report_uninferred_type_params(enum_name, &generics, &bindings, callee.span);
        }
        let ret_args: Vec<Ty> = generics
            .iter()
            .map(|g| bindings.get(g).cloned().unwrap_or(Ty::Error))
            .collect();
        let instance: HashMap<String, Ty> = generics
            .iter()
            .cloned()
            .zip(ret_args.iter().cloned())
            .collect();
        let ret = Ty::Named {
            name: enum_name.to_string(),
            args: ret_args,
        };
        callee.ty = Ty::Fn {
            params: params.iter().map(|p| p.substitute(&instance)).collect(),
            ret: Box::new(ret.clone()),
        };
        HirExpr {
            kind: HirExprKind::Call {
                callee: HirCallee::Dynamic(Box::new(callee)),
                args: lowered,
            },
            ty: ret,
            span,
        }
    }

    fn resolve_enum_variant_pattern(
        &mut self,
        path: &ast::Path,
        span: ByteSpan,
    ) -> Option<(Option<EnumId>, String, String, EnumVariantMetaKind)> {
        match path.segments.as_slice() {
            [enum_seg, var_seg] => {
                let Some(&eid) = self.lowerer.enum_map.get(&enum_seg.name) else {
                    self.lowerer.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined enum '{}' in pattern.", enum_seg.name),
                        enum_seg.span,
                        format!("enum '{}' is not defined", enum_seg.name),
                    );
                    return None;
                };
                let emeta = self.lowerer.enums[eid.0].clone();
                self.lowerer
                    .record_definition(enum_seg.span, None, emeta.span);
                self.lowerer.record_api_use(
                    enum_seg.span,
                    None,
                    &ApiKey::Type(enum_seg.name.clone()),
                );
                let Some(vmeta) = emeta.variants.iter().find(|v| v.name == var_seg.name) else {
                    self.lowerer.emit_error(
                        ErrorCode::E4008,
                        format!(
                            "Unknown variant '{}' on enum '{}'.",
                            var_seg.name, emeta.name
                        ),
                        var_seg.span,
                        format!("no variant '{}' on enum '{}'", var_seg.name, emeta.name),
                    );
                    return None;
                };
                self.lowerer
                    .record_definition(var_seg.span, None, vmeta.span);
                Some((
                    Some(eid),
                    emeta.name,
                    vmeta.name.clone(),
                    vmeta.kind.clone(),
                ))
            }
            [mod_seg, enum_seg, var_seg] => {
                let Some((mod_path, _)) = self.lowerer.import_aliases.get(&mod_seg.name).cloned()
                else {
                    self.lowerer.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined module alias '{}' in pattern.", mod_seg.name),
                        mod_seg.span,
                        "module is not imported",
                    );
                    return None;
                };
                let Some(export) = self.lowerer.registry.and_then(|r| r.get(&mod_path)) else {
                    self.lowerer.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined module '{mod_path}' in pattern."),
                        mod_seg.span,
                        "module not found",
                    );
                    return None;
                };
                let Some((is_pub, he)) = export.enums.get(&enum_seg.name).cloned() else {
                    self.lowerer.emit_error(
                        ErrorCode::E4002,
                        format!("Undefined enum '{}' in module '{mod_path}'.", enum_seg.name),
                        enum_seg.span,
                        format!("module '{mod_path}' has no enum '{}'", enum_seg.name),
                    );
                    return None;
                };
                self.lowerer
                    .record_definition(mod_seg.span, Some(&mod_path), ByteSpan::default());
                if !is_pub {
                    self.lowerer.emit_error(
                        ErrorCode::E4011,
                        format!(
                            "Enum '{}' from module '{}' is private; mark it 'pub enum' to match it here.",
                            enum_seg.name, mod_path
                        ),
                        enum_seg.span,
                        "private enum cannot be accessed outside its module",
                    );
                } else {
                    self.lowerer
                        .record_definition(enum_seg.span, Some(&mod_path), he.span);
                    self.lowerer.record_api_use(
                        mod_seg.span.merge(enum_seg.span),
                        Some(&mod_path),
                        &ApiKey::Type(enum_seg.name.clone()),
                    );
                }
                let Some(vmeta) = he.variants.iter().find(|v| v.name == var_seg.name) else {
                    self.lowerer.emit_error(
                        ErrorCode::E4008,
                        format!(
                            "Unknown variant '{}' on enum '{mod_path}.{}'.",
                            var_seg.name, he.name
                        ),
                        var_seg.span,
                        format!("no variant '{}' on enum '{}'", var_seg.name, he.name),
                    );
                    return None;
                };
                if is_pub {
                    self.lowerer
                        .record_definition(var_seg.span, Some(&mod_path), vmeta.span);
                }
                let kind = match &vmeta.kind {
                    HirEnumVariantKind::Unit => EnumVariantMetaKind::Unit,
                    HirEnumVariantKind::Tuple(tys) => EnumVariantMetaKind::Tuple(tys.clone()),
                    HirEnumVariantKind::Struct(fields) => EnumVariantMetaKind::Struct(
                        fields.iter().map(StructFieldMeta::from).collect(),
                    ),
                };
                Some((
                    None,
                    format!("{mod_path}.{}", he.name),
                    vmeta.name.clone(),
                    kind,
                ))
            }
            _ => {
                self.lowerer.emit_error(
                    ErrorCode::E4002,
                    "Unsupported variant pattern path.",
                    span,
                    "expected 'Enum.Variant' or 'module.Enum.Variant'",
                );
                None
            }
        }
    }
}

fn block_always_returns(block: &HirBlock) -> bool {
    // Its `return` ends the block, and the enclosing body goes on.
    if block.ends_return {
        return false;
    }
    for stmt in &block.stmts {
        match stmt {
            HirStmt::Return { .. } => return true,
            HirStmt::Expr(e) if expr_always_returns(e) => return true,
            _ => {}
        }
    }
    block.tail_expr.as_deref().is_some_and(expr_always_returns)
}

fn expr_always_returns(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::If {
            then_branch,
            else_branch: Some(el),
            ..
        } => block_always_returns(then_branch) && expr_always_returns(el),
        HirExprKind::Match { arms, .. } => {
            !arms.is_empty() && arms.iter().all(|a| expr_always_returns(&a.body))
        }
        HirExprKind::Block(b) => block_always_returns(b),
        // `std.process.exit` ends the process.
        HirExprKind::Call {
            callee: HirCallee::ImportedFunction { module, name, .. },
            ..
        } => module == "std.process" && name == "exit",
        _ => false,
    }
}

/// The names an irrefutable `let` pattern binds, each with the part of `source` it takes
/// (`tmp.1.0` for `b` in `(a, (b, _))`). The span of the first part that may not match goes to
/// `refutable`.
fn collect_let_bindings(
    pat: &HirPattern,
    source: HirExpr,
    bindings: &mut Vec<(LocalId, HirExpr)>,
    refutable: &mut Option<ByteSpan>,
) {
    match &pat.kind {
        HirPatternKind::Wildcard | HirPatternKind::Error => {}
        HirPatternKind::Binding(id) => bindings.push((*id, source)),
        HirPatternKind::Tuple(elems) => {
            let elem_tys = match &source.ty {
                Ty::Tuple(tys) => tys.clone(),
                _ => Vec::new(),
            };
            for (i, elem) in elems.iter().enumerate() {
                let field = HirExpr {
                    kind: HirExprKind::Field {
                        base: Box::new(source.clone()),
                        field: i.to_string(),
                        field_span: elem.span,
                    },
                    ty: elem_tys.get(i).cloned().unwrap_or(Ty::Error),
                    span: elem.span,
                };
                collect_let_bindings(elem, field, bindings, refutable);
            }
        }
        _ => {
            refutable.get_or_insert(pat.span);
        }
    }
}

/// Whether `open` and `expected` are the same kind of type, so a binding of type `open` can
/// learn `expected`.
fn same_constructor(open: &Ty, expected: &Ty) -> bool {
    matches!(
        (open, expected),
        (Ty::Optional(_), Ty::Optional(_))
            | (Ty::Result { .. }, Ty::Result { .. })
            | (Ty::List(_), Ty::List(_))
            | (Ty::Map { .. }, Ty::Map { .. })
            | (Ty::Tuple(_), Ty::Tuple(_))
    ) || matches!((open, expected), (Ty::Named { name: a, .. }, Ty::Named { name: b, .. }) if a == b)
}

/// Gives a branch of an `if`/`match` the type the branches unified to. `Ok(1)` alone is
/// `Result<i64, ?>`; once the other branch supplies the error type, the constructor, its block
/// and the temporaries lowered from them carry the full `Result<i64, str>`, so code generation
/// allocates and releases one layout.
fn refine_branch_ty(expr: &mut HirExpr, ty: &Ty) {
    if expr.ty == *ty
        || expr.ty.is_error()
        || *ty == Ty::Unit
        || unify_branch_types(&expr.ty, ty).as_ref() != Some(ty)
    {
        return;
    }
    let widened = !ty.agrees_with(&expr.ty);
    let plain_ty = expr.ty.clone();
    let diverges = expr_always_returns(expr);
    expr.ty = ty.clone();
    match &mut expr.kind {
        // The values its `return`s give have the type of the block too, so it is boxed whole.
        HirExprKind::Block(block) if !block.ends_return => refine_block_ty(block, ty),
        HirExprKind::If {
            then_branch,
            else_branch: Some(else_branch),
            ..
        } => {
            refine_block_ty(then_branch, ty);
            refine_branch_ty(else_branch, ty);
        }
        HirExprKind::Match { arms, .. } => {
            for arm in arms {
                refine_branch_ty(&mut arm.body, ty);
            }
        }
        // A `T` in a `T?` slot is boxed as `Some(value)` (P13), also when `T` is optional.
        _ if widened && !diverges => {
            let Ty::Optional(inner) = ty else {
                return;
            };
            let span = expr.span;
            let mut value = std::mem::replace(
                expr,
                HirExpr {
                    kind: HirExprKind::Error,
                    ty: ty.clone(),
                    span,
                },
            );
            value.ty = plain_ty;
            refine_branch_ty(&mut value, inner);
            expr.kind = HirExprKind::Call {
                callee: HirCallee::BuiltinSome,
                args: vec![value],
            };
        }
        _ => {}
    }
}

/// Places the literal of a constant where the constant is used.
fn set_literal_span(literal: &mut HirExpr, span: ByteSpan) {
    literal.span = span;
    if let HirExprKind::Call { args, .. } = &mut literal.kind {
        args.iter_mut().for_each(|arg| set_literal_span(arg, span));
    }
}

/// The type `expr` itself has in a slot of type `ty`. An expression that never makes an
/// optional, such as a literal, is checked as the `T` of a `T?` and boxed by the slot.
fn slot_payload<'t>(expr: &ast::Expr, mut ty: &'t Ty) -> &'t Ty {
    use ast::{BinaryOp, ExprKind};
    let plain = match &expr.kind {
        ExprKind::IntLit(_)
        | ExprKind::FloatLit(_)
        | ExprKind::ListLit(_)
        | ExprKind::MapLit(_)
        | ExprKind::TupleLit(_)
        | ExprKind::StructLit { .. }
        | ExprKind::Lambda { .. }
        | ExprKind::Unary {
            op: ast::UnaryOp::Neg | ast::UnaryOp::BitNot,
            ..
        } => true,
        ExprKind::Binary { op, .. } => !matches!(op, BinaryOp::Coalesce),
        ExprKind::Call { callee, .. } => {
            matches!(&callee.kind, ExprKind::Ident(id) if matches!(id.name.as_str(), "Ok" | "Err"))
        }
        // `{}` is an empty map where a map is expected.
        ExprKind::Block(block) => block.stmts.is_empty() && block.tail_expr.is_none(),
        _ => false,
    };
    if plain {
        while let Ty::Optional(inner) = ty {
            ty = inner;
        }
    }
    ty
}

/// Boxes `expr` as `Some(expr)` when it is a `T` given where `expected` is `T?`, through the
/// branches of an `if`, `match` or block (P13). `T` can be optional itself: an `i64?` in an
/// `i64??` slot is boxed once. A bare `none` has no depth of its own and fills the slot itself.
fn coerce_optional(expr: &mut HirExpr, expected: &Ty) {
    if matches!(expected, Ty::Optional(_))
        && !expected.agrees_with(&expr.ty)
        && let Some(ty) = unify_branch_types(&expr.ty, expected)
    {
        refine_branch_ty(expr, &ty);
    }
}

fn refine_block_ty(block: &mut HirBlock, ty: &Ty) {
    if let Some(tail) = block.tail_expr.as_deref_mut() {
        refine_branch_ty(tail, ty);
        if block.ty == tail.ty || unify_branch_types(&block.ty, ty).as_ref() == Some(ty) {
            block.ty = tail.ty.clone();
        }
    }
}

/// Where a call's omitted arguments take their defaults from.
enum DefaultSource {
    /// This module's declaration, checked in place.
    Local,
    /// The function `module` exports for each default of `owner` (`fn` or `Type$method`).
    Imported { module: String, owner: String },
}

/// A default declared in this module, to be exported as a function.
struct DefaultThunk {
    name: String,
    /// How a type mismatch names the default (see `check_default`).
    what: &'static str,
    generics: Vec<String>,
    bounds: Vec<(String, String)>,
    ty: Ty,
    expr: ast::Expr,
}

/// The methods of `std.arena.Pool`.
const POOL_METHODS: &[&str] = &[
    "insert", "get", "set", "remove", "contains", "len", "is_empty", "clear",
];

/// The function for a method with signature `sig` of an implementation for `target` (see
/// [`HirImpl::functions`]).
fn impl_fn_sig(
    id: FnId,
    sig: &FnSig,
    trait_name: Option<&str>,
    target: &Ty,
    impl_generics: &[String],
) -> FnSig {
    let mut sig = sig.clone();
    sig.id = id;
    let owner = trait_name.map_or_else(String::new, |t| format!("{}-", t.replace('.', "--")));
    sig.name = format!(
        "{owner}{}{IMPL_FN}{}",
        sig.name,
        encode_symbol(&target.to_string())
    );
    // A method of a type of this module that can be a WIT export stays one.
    sig.is_pub &= !sig.params.first().is_some_and(|p| p.is_self)
        && matches!(target, Ty::Named { name, args } if args.is_empty() && !name.contains('.'));
    sig.generic_params
        .splice(0..0, impl_generics.iter().cloned());
    if let Some(receiver) = sig.params.first_mut() {
        receiver.is_self = false;
    }
    sig
}

fn param_default_thunks(
    decl: &ast::FnDecl,
    sig: &FnSig,
    owner: &str,
    impl_generics: &[String],
) -> Vec<DefaultThunk> {
    let generics: Vec<String> = impl_generics
        .iter()
        .chain(&sig.generic_params)
        .cloned()
        .collect();
    decl.params
        .iter()
        .zip(&sig.params)
        .filter_map(|(p, hir_p)| {
            Some(DefaultThunk {
                name: format!("{owner}$default${}", hir_p.name),
                what: "default argument",
                generics: generics.clone(),
                bounds: sig.generic_bounds.clone(),
                ty: hir_p.ty.clone(),
                expr: p.default.clone()?,
            })
        })
        .collect()
}

/// The exported function for a field default of `owner` (`Struct` or `Enum.Variant`).
fn field_default_thunk_name(owner: &str, field: &str) -> String {
    format!("{}$field${field}", owner.replace('.', "$"))
}

/// A call to the function another module exports for one of its defaults.
fn default_thunk_call(module: &str, name: String, ty: Ty, span: ByteSpan) -> HirExpr {
    HirExpr {
        kind: HirExprKind::Call {
            callee: HirCallee::ImportedFunction {
                module: module.to_string(),
                name,
                param_muts: Vec::new(),
            },
            args: Vec::new(),
        },
        ty,
        span,
    }
}

/// Combines two compatible equality-operand types so that an uninferred half on one side
/// (`Ok(1)` vs `Err("e")`, `none` vs `i64?`, etc.) takes the concrete type from the other.
fn merge_eq_ty(lhs: &Ty, rhs: &Ty) -> Ty {
    if lhs.is_error() {
        return rhs.clone();
    }
    if rhs.is_error() {
        return lhs.clone();
    }
    match (lhs, rhs) {
        (
            Ty::Result {
                ok: l_ok,
                err: l_err,
            },
            Ty::Result {
                ok: r_ok,
                err: r_err,
            },
        ) => Ty::Result {
            ok: Box::new(merge_eq_ty(l_ok, r_ok)),
            err: Box::new(merge_eq_ty(l_err, r_err)),
        },
        (Ty::Optional(l_inner), Ty::Optional(r_inner)) => {
            Ty::Optional(Box::new(merge_eq_ty(l_inner, r_inner)))
        }
        (Ty::List(l_elem), Ty::List(r_elem)) => Ty::List(Box::new(merge_eq_ty(l_elem, r_elem))),
        (Ty::Tuple(l_elems), Ty::Tuple(r_elems)) if l_elems.len() == r_elems.len() => Ty::Tuple(
            l_elems
                .iter()
                .zip(r_elems)
                .map(|(a, b)| merge_eq_ty(a, b))
                .collect(),
        ),
        (
            Ty::Map {
                key: l_key,
                value: l_val,
            },
            Ty::Map {
                key: r_key,
                value: r_val,
            },
        ) => Ty::Map {
            key: Box::new(merge_eq_ty(l_key, r_key)),
            value: Box::new(merge_eq_ty(l_val, r_val)),
        },
        _ => lhs.clone(),
    }
}

/// Fills the parts of a compared type that neither operand decides: the other half of
/// `Ok(a) == Ok(b)` and the element of `Ok(none) == Ok(none)` or `[] == []`. No value of such a
/// part exists, so it is `()`, or `i64` for the key of an empty map. A type that is unknown as
/// a whole comes from an error and stays.
fn default_uninferred_parts(ty: &Ty) -> Ty {
    let part = |ty: &Ty| match ty {
        Ty::Error => Ty::Unit,
        ty => default_uninferred_parts(ty),
    };
    match ty {
        Ty::Result { ok, err } => Ty::Result {
            ok: Box::new(part(ok)),
            err: Box::new(part(err)),
        },
        Ty::Optional(inner) => Ty::Optional(Box::new(part(inner))),
        Ty::List(elem) => Ty::List(Box::new(part(elem))),
        Ty::Tuple(elems) => Ty::Tuple(elems.iter().map(part).collect()),
        Ty::Map { key, value } => Ty::Map {
            key: Box::new(match key.as_ref() {
                Ty::Error => Ty::I64,
                key => default_uninferred_parts(key),
            }),
            value: Box::new(part(value)),
        },
        _ => ty.clone(),
    }
}

/// Whether `expr` contains a real type-error leaf (not merely an uninferred `none` or
/// opposite `Result` constructor half).
fn expr_has_error_leaf(expr: &HirExpr) -> bool {
    match &expr.kind {
        HirExprKind::NoneLit => false,
        HirExprKind::Call {
            callee: HirCallee::BuiltinOk | HirCallee::BuiltinErr | HirCallee::BuiltinSome,
            args,
        } => args.iter().any(expr_has_error_leaf),
        HirExprKind::TupleLit(items) | HirExprKind::ListLit(items) => {
            items.iter().any(expr_has_error_leaf)
        }
        _ => expr.ty.is_error(),
    }
}

/// Whether `ty` still contains `Ty::Error` anywhere inside it.
fn contains_error_ty(ty: &Ty) -> bool {
    match ty {
        Ty::Error => true,
        Ty::Optional(inner) | Ty::List(inner) | Ty::Mut(inner) => contains_error_ty(inner),
        Ty::Result { ok, err } => contains_error_ty(ok) || contains_error_ty(err),
        Ty::Tuple(elems) => elems.iter().any(contains_error_ty),
        Ty::Map { key, value } => contains_error_ty(key) || contains_error_ty(value),
        Ty::Named { args, .. } => args.iter().any(contains_error_ty),
        Ty::Fn { params, ret } => params.iter().any(contains_error_ty) || contains_error_ty(ret),
        _ => false,
    }
}

/// Propagates the unified comparison type back into constructor expressions whose missing
/// half was `Ty::Error`, so MIR and every backend see the same concrete type on both sides.
/// MIR also gives an open `let` initializer (`let m = {:}`) the type its binding learned.
pub fn refine_expr_ty(expr: &mut HirExpr, target: &Ty) {
    if !contains_error_ty(&expr.ty) || !expr.ty.is_assignable_from(target) {
        return;
    }
    expr.ty = target.clone();
    match (&mut expr.kind, target) {
        (
            HirExprKind::Call {
                callee: HirCallee::BuiltinOk,
                args,
            },
            Ty::Result { ok, .. },
        ) if !args.is_empty() => refine_expr_ty(&mut args[0], ok),
        (
            HirExprKind::Call {
                callee: HirCallee::BuiltinErr,
                args,
            },
            Ty::Result { err, .. },
        ) if !args.is_empty() => refine_expr_ty(&mut args[0], err),
        (
            HirExprKind::Call {
                callee: HirCallee::BuiltinSome,
                args,
            },
            Ty::Optional(inner),
        ) if !args.is_empty() => refine_expr_ty(&mut args[0], inner),
        (HirExprKind::TupleLit(items), Ty::Tuple(elems)) if items.len() == elems.len() => {
            for (item, elem) in items.iter_mut().zip(elems) {
                refine_expr_ty(item, elem);
            }
        }
        (HirExprKind::ListLit(items), Ty::List(elem)) => {
            for item in items.iter_mut() {
                refine_expr_ty(item, elem);
            }
        }
        (HirExprKind::MapLit(entries), Ty::Map { key, value }) => {
            for entry in entries.iter_mut() {
                refine_expr_ty(&mut entry.key, key);
                refine_expr_ty(&mut entry.value, value);
            }
        }
        _ => {}
    }
}
