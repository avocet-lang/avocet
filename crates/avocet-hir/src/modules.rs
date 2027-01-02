use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use avocet_diag::{ByteSpan, Diagnostic, ErrorCode, Severity};

use crate::const_eval::{const_literal, eval_consts};
use crate::hir::{
    FnSig, HirConst, HirEnum, HirEnumVariantKind, HirExprKind, HirProgram, HirStruct, HirTrait,
};
use crate::ty::Ty;

/// Exported method metadata attached to a type in a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportedMethod {
    pub is_pub: bool,
    /// The trait of the implementation, qualified by its module.
    pub trait_name: Option<String>,
    pub impl_generic_params: Vec<String>,
    pub target_type: Ty,
    pub sig: FnSig,
    /// See [`crate::hir::HirImpl::functions`].
    pub function: Option<String>,
}

/// A trait implementation of a module, with its type and traits qualified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportedTraitImpl {
    /// The module with the implementation.
    pub module: String,
    pub trait_name: String,
    pub target_type: Ty,
    pub generic_params: Vec<String>,
    pub generic_bounds: Vec<(String, String)>,
}

impl ExportedTraitImpl {
    /// Whether both implement one trait for a common type.
    pub(crate) fn overlaps(&self, other: &Self) -> bool {
        self.trait_name == other.trait_name
            && self
                .target_type
                .erase_params(&self.generic_params)
                .agrees_with(&other.target_type.erase_params(&other.generic_params))
    }
}

/// Exported symbol surface of a single compiled Avocet module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModuleExport {
    pub module_path: String,
    /// Canonical paths of non-foreign modules this module directly imports (`use`), sorted.
    pub imports: Vec<String>,
    pub functions: HashMap<String, (bool, FnSig)>,
    /// Constants with their initializers evaluated: each value is a literal, or
    /// `HirExprKind::Error` when the constant has no scalar or `str` value.
    pub consts: HashMap<String, HirConst>,
    pub structs: HashMap<String, (bool, HirStruct)>,
    pub enums: HashMap<String, (bool, HirEnum)>,
    pub traits: HashMap<String, (bool, HirTrait)>,
    pub methods_by_type: HashMap<String, Vec<ExportedMethod>>,
    pub trait_impls: Vec<ExportedTraitImpl>,
    /// See [`HirProgram::type_bounds`]; the traits are named as this module names them.
    pub type_bounds: std::collections::BTreeMap<String, Vec<crate::hir::TypeBound>>,
    /// `@deprecated` / `@experimental` status keyed by [`crate::ApiKey::as_key`] (RFC-0020).
    /// The declaration locations survive [`Self::strip_spans`] so importers can report them.
    pub api_status: crate::attributes::ApiStatusTable,
}

impl ModuleExport {
    pub fn from_hir(module_path: impl Into<String>, hir: &HirProgram) -> Self {
        let module_path = module_path.into();
        let mut local_types: HashSet<String> = HashSet::new();
        for s in &hir.structs {
            local_types.insert(s.name.clone());
        }
        for e in &hir.enums {
            local_types.insert(e.name.clone());
        }
        for t in &hir.traits {
            local_types.insert(t.name.clone());
        }

        let imports: Vec<String> = hir
            .imports
            .iter()
            .filter(|u| u.foreign.is_none())
            .map(|u| u.path.join("."))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        let mut export = Self {
            module_path: module_path.clone(),
            imports,
            type_bounds: hir.type_bounds.clone(),
            api_status: hir.api_status.clone(),
            ..Self::default()
        };

        for f in &hir.functions {
            let sig = qualify_fn_sig(&f.sig, &local_types, &module_path);
            export
                .functions
                .insert(f.sig.name.clone(), (f.sig.is_pub, sig));
        }
        let const_values = eval_consts(hir.imported_consts.iter().chain(&hir.consts));
        for c in &hir.consts {
            let ty = qualify_ty(&c.ty, &local_types, &module_path);
            let value = const_values
                .get(&c.name)
                .and_then(|value| const_literal(value, &ty))
                .unwrap_or_else(|| crate::hir::HirExpr {
                    kind: HirExprKind::Error,
                    ty: ty.clone(),
                    span: ByteSpan::default(),
                });
            export.consts.insert(
                c.name.clone(),
                HirConst {
                    is_pub: c.is_pub,
                    name: c.name.clone(),
                    ty,
                    value,
                    span: c.span,
                },
            );
        }
        for s in &hir.structs {
            let mut qs = s.clone();
            for field in &mut qs.fields {
                field.ty = qualify_ty(&field.ty, &local_types, &module_path);
            }
            export.structs.insert(s.name.clone(), (s.is_pub, qs));
        }
        for e in &hir.enums {
            let mut qe = e.clone();
            for v in &mut qe.variants {
                match &mut v.kind {
                    crate::hir::HirEnumVariantKind::Unit => {}
                    crate::hir::HirEnumVariantKind::Tuple(tys) => {
                        for t in tys {
                            *t = qualify_ty(t, &local_types, &module_path);
                        }
                    }
                    crate::hir::HirEnumVariantKind::Struct(fields) => {
                        for field in fields {
                            field.ty = qualify_ty(&field.ty, &local_types, &module_path);
                        }
                    }
                }
            }
            export.enums.insert(e.name.clone(), (e.is_pub, qe));
        }
        for t in &hir.traits {
            let mut qt = t.clone();
            for m in &mut qt.methods {
                *m = qualify_fn_sig(m, &local_types, &module_path);
            }
            for clause in qt.contracts.iter_mut().flat_map(|m| &mut m.clauses) {
                for old in &mut clause.olds {
                    old.ty = qualify_ty(&old.ty, &local_types, &module_path);
                }
            }
            export.traits.insert(t.name.clone(), (t.is_pub, qt));
        }
        for imp in &hir.impls {
            let q_target = qualify_ty(&imp.target_type, &local_types, &module_path);
            let qualify_trait = |name: &String| {
                if hir.traits.iter().any(|t| t.name == *name) {
                    format!("{module_path}.{name}")
                } else {
                    name.clone()
                }
            };
            let trait_name = imp.trait_name.as_ref().map(qualify_trait);
            if let Some(trait_name) = &trait_name {
                export.trait_impls.push(ExportedTraitImpl {
                    module: module_path.clone(),
                    trait_name: trait_name.clone(),
                    target_type: q_target.clone(),
                    generic_params: imp.generic_params.clone(),
                    generic_bounds: imp
                        .generic_bounds
                        .iter()
                        .map(|(param, bound)| (param.clone(), qualify_trait(bound)))
                        .collect(),
                });
            }
            let entry = export
                .methods_by_type
                .entry(q_target.method_owner())
                .or_default();
            for (i, m) in imp.methods.iter().enumerate() {
                // Trait impl methods are always accessible when the trait/type is in scope.
                let is_pub = imp.trait_name.is_some() || m.sig.is_pub;
                entry.push(ExportedMethod {
                    is_pub,
                    trait_name: trait_name.clone(),
                    impl_generic_params: imp.generic_params.clone(),
                    target_type: q_target.clone(),
                    sig: qualify_fn_sig(&m.sig, &local_types, &module_path),
                    function: imp
                        .functions
                        .get(i)
                        .and_then(|id| hir.fn_sig((*id)?))
                        .map(|sig| sig.name.clone()),
                });
            }
        }

        export
    }

    /// Zeroes the source byte spans in this export surface so `salsa` early-cutoff compares
    /// pure semantic API signatures (immune to line-number shifts from function body edits).
    /// Struct `invariant` clauses and contracts of trait methods keep theirs, so an edit above
    /// one reaches the importers.
    pub fn strip_spans(&mut self) {
        self.normalize_spans(false);
    }

    /// Retains navigation targets while clearing parameter locations and default expressions
    /// that belong to the defining module rather than the importer.
    pub fn retain_definition_spans(&mut self) {
        self.normalize_spans(true);
    }

    fn normalize_spans(&mut self, keep_definitions: bool) {
        let z = ByteSpan::new(0, 0);
        for (_, sig) in self.functions.values_mut() {
            normalize_fn_sig_spans(sig, keep_definitions);
        }
        if !keep_definitions {
            for c in self.consts.values_mut() {
                c.span = z;
            }
            for (_, e) in self.enums.values_mut() {
                e.strip_spans();
            }
        }
        for (_, s) in self.structs.values_mut() {
            // `s.invariants` stay as they are: an importer checks them where it builds or
            // changes a record, and a violation names the clause by its span.
            if !keep_definitions {
                s.strip_spans();
            }
            for f in &mut s.fields {
                // Importers only need to know that a default exists: they call the function
                // the defining module exports for it.
                if f.default.is_some() {
                    f.default = Some(crate::hir::HirExpr {
                        kind: crate::hir::HirExprKind::Error,
                        ty: f.ty.clone(),
                        span: z,
                    });
                }
            }
        }
        for (_, t) in self.traits.values_mut() {
            if !keep_definitions {
                t.span = z;
            }
            for m in &mut t.methods {
                normalize_fn_sig_spans(m, keep_definitions);
            }
            // The clauses keep their spans like invariants: a violation in an implementation
            // names them.
            if !keep_definitions {
                for m in &mut t.contracts {
                    m.site = None;
                    m.clauses.iter_mut().for_each(|clause| clause.site = None);
                }
            }
        }
        for methods in self.methods_by_type.values_mut() {
            for m in methods {
                normalize_fn_sig_spans(&mut m.sig, keep_definitions);
            }
        }
    }
}

impl HirStruct {
    /// Clears the source positions of the declaration and its fields. The spans of its
    /// invariants stay: a violation names the clause by them.
    pub fn strip_spans(&mut self) {
        self.span = ByteSpan::default();
        for field in &mut self.fields {
            field.span = ByteSpan::default();
        }
    }
}

impl HirEnum {
    /// Clears the source positions of the declaration, its variants and their fields.
    pub fn strip_spans(&mut self) {
        self.span = ByteSpan::default();
        for variant in &mut self.variants {
            variant.span = ByteSpan::default();
            if let HirEnumVariantKind::Struct(fields) = &mut variant.kind {
                for field in fields {
                    field.span = ByteSpan::default();
                }
            }
        }
    }
}

impl FnSig {
    /// Clears the source positions of the declaration and its parameters.
    pub fn strip_spans(&mut self) {
        normalize_fn_sig_spans(self, false);
    }
}

fn normalize_fn_sig_spans(sig: &mut FnSig, keep_definition: bool) {
    if !keep_definition {
        sig.span = ByteSpan::default();
        if let Some(blocker) = &mut sig.contract_blocker {
            blocker.origin = None;
        }
    }
    for p in &mut sig.params {
        p.span = ByteSpan::default();
        p.insert_mut_at = 0;
    }
}

fn qualify_fn_sig(sig: &FnSig, local_types: &HashSet<String>, mod_path: &str) -> FnSig {
    let mut out = sig.clone();
    for p in &mut out.params {
        p.ty = qualify_ty(&p.ty, local_types, mod_path);
    }
    out.return_type = qualify_ty(&out.return_type, local_types, mod_path);
    out
}

fn qualify_ty(ty: &Ty, local_types: &HashSet<String>, mod_path: &str) -> Ty {
    match ty {
        Ty::Named { name, args } => {
            let new_name = if local_types.contains(name) {
                format!("{mod_path}.{name}")
            } else {
                name.clone()
            };
            Ty::Named {
                name: new_name,
                args: args
                    .iter()
                    .map(|a| qualify_ty(a, local_types, mod_path))
                    .collect(),
            }
        }
        Ty::List(inner) => Ty::List(Box::new(qualify_ty(inner, local_types, mod_path))),
        Ty::Map { key, value } => Ty::Map {
            key: Box::new(qualify_ty(key, local_types, mod_path)),
            value: Box::new(qualify_ty(value, local_types, mod_path)),
        },
        Ty::Tuple(elems) => Ty::Tuple(
            elems
                .iter()
                .map(|e| qualify_ty(e, local_types, mod_path))
                .collect(),
        ),
        Ty::Optional(inner) => Ty::Optional(Box::new(qualify_ty(inner, local_types, mod_path))),
        Ty::Mut(inner) => Ty::Mut(Box::new(qualify_ty(inner, local_types, mod_path))),
        Ty::Result { ok, err } => Ty::Result {
            ok: Box::new(qualify_ty(ok, local_types, mod_path)),
            err: Box::new(qualify_ty(err, local_types, mod_path)),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|p| qualify_ty(p, local_types, mod_path))
                .collect(),
            ret: Box::new(qualify_ty(ret, local_types, mod_path)),
        },
        other => other.clone(),
    }
}

/// A rejected import and its diagnostic code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportError {
    pub code: ErrorCode,
    pub message: String,
}

impl From<String> for ImportError {
    fn from(message: String) -> Self {
        Self {
            code: ErrorCode::E4002,
            message,
        }
    }
}

/// Registry of available modules for cross-file `use` path resolution.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModuleRegistry {
    pub modules: HashMap<String, Arc<ModuleExport>>,
    import_names: HashMap<String, String>,
    import_errors: HashMap<String, ImportError>,
    /// Directories searched for `use c "header.h"` after the importing file's directory: a
    /// package's `[native] include-dirs` and `-I` (NAT-4).
    pub c_include_dirs: Vec<std::path::PathBuf>,
    /// C header preprocessor target triple. `None` means the compiler host.
    pub c_target: Option<String>,
}

impl ModuleRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, export: ModuleExport) {
        self.register_shared(Arc::new(export));
    }

    pub fn register_shared(&mut self, export: Arc<ModuleExport>) {
        self.modules.insert(export.module_path.clone(), export);
    }

    pub fn get(&self, module_path: &str) -> Option<&ModuleExport> {
        self.modules.get(module_path).map(Arc::as_ref)
    }

    pub fn bind_import(&mut self, written: String, module: String) {
        self.import_names.insert(written, module);
    }

    pub fn reject_import(&mut self, written: String, reason: impl Into<ImportError>) {
        self.import_errors.insert(written, reason.into());
    }

    pub(crate) fn import_name<'a>(&'a self, written: &'a str) -> &'a str {
        self.import_names
            .get(written)
            .map_or(written, String::as_str)
    }

    pub(crate) fn import_error(&self, written: &str) -> Option<&ImportError> {
        self.import_errors.get(written)
    }
}

/// Aggregated result of lowering a multi-file Avocet project.
#[derive(Clone, Debug)]
pub struct ProjectHirResult {
    pub modules: HashMap<String, HirProgram>,
    pub registry: ModuleRegistry,
    pub diagnostics: Vec<Diagnostic>,
}

impl ProjectHirResult {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }
}

/// Orders modules so dependencies imported via `use` are lowered before their dependents.
pub(crate) fn toposort_module_indices(
    modules: &[(String, &avocet_diag::SourceFile, &avocet_parser::Program)],
) -> Vec<usize> {
    let name_to_idx: HashMap<&str, usize> = modules
        .iter()
        .enumerate()
        .map(|(i, (name, _, _))| (name.as_str(), i))
        .collect();

    let mut visited = vec![false; modules.len()];
    let mut in_stack = HashSet::new();
    let mut order = Vec::with_capacity(modules.len());

    fn dfs(
        idx: usize,
        modules: &[(String, &avocet_diag::SourceFile, &avocet_parser::Program)],
        name_to_idx: &HashMap<&str, usize>,
        visited: &mut [bool],
        in_stack: &mut HashSet<usize>,
        order: &mut Vec<usize>,
    ) {
        if visited[idx] || in_stack.contains(&idx) {
            return;
        }
        in_stack.insert(idx);
        for item in &modules[idx].2.items {
            if let avocet_parser::Item::Use(u) = item {
                let dep = u
                    .path
                    .segments
                    .iter()
                    .map(|s| s.name.as_str())
                    .collect::<Vec<_>>()
                    .join(".");
                if let Some(&dep_idx) = name_to_idx.get(dep.as_str()) {
                    dfs(dep_idx, modules, name_to_idx, visited, in_stack, order);
                }
            }
        }
        in_stack.remove(&idx);
        visited[idx] = true;
        order.push(idx);
    }

    for i in 0..modules.len() {
        dfs(
            i,
            modules,
            &name_to_idx,
            &mut visited,
            &mut in_stack,
            &mut order,
        );
    }
    order
}
