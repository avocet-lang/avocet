//! Cross-module generic instantiation (Week 85, GEN-1).
//!
//! A module that calls a generic function of another module cannot specialize it: the template's
//! body, ids and private items belong to the defining module. Instead the caller names a concrete
//! instance, `name$<encoded type arguments>`, and records a [`GenericInstance`] request. The
//! driver lowers the defining module again with the request, which monomorphizes the template
//! there and exports the instance like any other concrete function.
//!
//! Instances keep every parameter `Borrowed` (Perceus does not promote them to `Owned`). Callers
//! may be lowered before the instance exists, and an unknown callee is treated as borrowing every
//! argument, so both sides agree on the calling convention without another pass.

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};

use avocet_hir::{
    FnId, FnSig, HirEnum, HirEnumVariantKind, HirStruct, ModuleExport, Ty, encode_symbol,
    invariant_fn,
};

use crate::cfg::ParamOwnership;
use crate::invariants::{GenericRecords, type_args};
use crate::mir::{
    MirBlock, MirCallee, MirExpr, MirExprKind, MirFn, MirImplFn, MirProgram, MirStmt, MirStringPart,
};
use crate::monomorph::{EndlessInstances, exceeds_limits};
use crate::mvs::trait_method_name;

/// How many times a driver lowers a project's modules again for the instances they request of
/// each other. Instances can request further instances: `E4031` stops those whose types grow
/// without end, and this bounds everything else.
pub const MAX_GENERIC_ROUNDS: usize = 256;

/// The ownership of the parameters of other modules' functions and methods, by the name that a
/// call spells: `module.function` or `module.Type::method`.
pub type ImportedModes = HashMap<String, Vec<ParamOwnership>>;

/// The [`ImportedModes`] that `program`, the lowered `module`, gives the modules that use it.
/// Instances of generic functions are among them, but always borrow (see the module docs).
pub fn export_param_modes(module: &str, program: &MirProgram) -> ImportedModes {
    let modes = |f: &MirFn| f.cfg.params.iter().map(|p| p.ownership).collect();
    let callable = |f: &MirFn| f.sig.is_pub && f.sig.generic_params.is_empty();
    let functions = program
        .functions
        .iter()
        .filter(|f| callable(f))
        .map(|f| (format!("{module}.{}", f.sig.name), modes(f)));
    let methods = program
        .impls
        .iter()
        .filter(|imp| imp.generic_params.is_empty())
        .filter_map(|imp| Some((imp, imp.target_type.named_type_name()?)))
        .filter(|(_, ty)| !ty.contains('.'))
        .flat_map(|(imp, ty)| {
            let methods = imp.methods.iter().filter(|m| callable(m));
            methods.map(move |m| (format!("{module}.{ty}::{}", m.sig.name), modes(m)))
        });
    let mut exports: ImportedModes = functions.chain(methods).collect();
    for name in &program.call_site_required {
        let qualified = format!("{module}.{name}");
        if exports.contains_key(&qualified) {
            exports.insert(
                format!("{}{qualified}", crate::call_site::IMPORT_PREFIX),
                Vec::new(),
            );
        }
    }
    exports
}

/// A concrete instance of a generic function that another module calls.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GenericInstance {
    /// The module that defines the template.
    pub module: String,
    /// The template function's name in its module, or the method's name for a method.
    pub template: String,
    /// For a generic method, the name of the type its impl targets, in the defining module.
    pub receiver: Option<String>,
    /// Concrete type arguments, spelled as the defining module sees them.
    pub type_args: Vec<Ty>,
}

impl GenericInstance {
    /// The instance's function name inside the defining module, and its export symbol suffix.
    pub fn export_name(&self) -> String {
        let args: Vec<String> = self.type_args.iter().map(ToString::to_string).collect();
        format!("{}${}", self.template, encode_symbol(&args.join(",")))
    }
}

/// Whether `name` is a cross-module generic instance created by [`GenericInstance::export_name`].
pub(crate) fn is_cross_module_instance(name: &str) -> bool {
    !name.starts_with('$') && name.contains('$')
}

/// What lowering one module needs to know about generics across module boundaries.
#[derive(Clone, Debug, Default)]
pub struct CrossModuleGenerics {
    /// The module being lowered.
    pub module: String,
    /// Generic functions of other modules, keyed `(module, name)`, as their exports spell them.
    imported: HashMap<(String, String), FnSig>,
    /// Methods of other modules' types that need specializing (their own type parameters, or a
    /// generic impl's), keyed `(qualified type, method)`.
    imported_methods: HashMap<(String, String), ImportedMethod>,
    /// The struct and enum names each module of the project defines.
    module_types: HashMap<String, HashSet<String>>,
    /// Instances of this module's generic functions that other modules call.
    pub instances: Vec<GenericInstance>,
    /// Definitions of other modules' types the instances use, under qualified names.
    foreign_structs: Vec<HirStruct>,
    foreign_enums: Vec<HirEnum>,
    /// The trait methods that functions of other modules implement. An instance can be for a
    /// type whose implementation this module does not import.
    impl_fns: Vec<MirImplFn>,
}

impl CrossModuleGenerics {
    /// Empty cross-module context for `module` when no dependency exports generic items and no
    /// cross-module instances are requested.
    pub fn for_module(module: &str) -> Self {
        Self {
            module: module.to_string(),
            ..Self::default()
        }
    }

    /// Collects the generic exports of every module in `exports` and the definitions `instances`
    /// need from modules other than `module`.
    pub fn new<E: Borrow<ModuleExport>>(
        module: &str,
        exports: &HashMap<String, E>,
        instances: Vec<GenericInstance>,
    ) -> Self {
        Self::build(module, exports, None, instances)
    }

    /// Like [`Self::new`], supplying `module`'s own struct/enum names directly so the caller
    /// does not need to build a [`ModuleExport`] for `module` itself.
    pub fn new_with_own_types<E: Borrow<ModuleExport>>(
        module: &str,
        own_types: HashSet<String>,
        exports: &HashMap<String, E>,
        instances: Vec<GenericInstance>,
    ) -> Self {
        Self::build(module, exports, Some(own_types), instances)
    }

    fn build<E: Borrow<ModuleExport>>(
        module: &str,
        exports: &HashMap<String, E>,
        own_types: Option<HashSet<String>>,
        instances: Vec<GenericInstance>,
    ) -> Self {
        let mut imported = HashMap::new();
        let mut imported_methods = HashMap::new();
        let mut module_types = HashMap::new();
        if let Some(types) = own_types {
            module_types.insert(module.to_string(), types);
        }
        for (name, export) in exports {
            let export = export.borrow();
            let types: HashSet<String> = export
                .structs
                .keys()
                .chain(export.enums.keys())
                .cloned()
                .collect();
            module_types.insert(name.clone(), types);
            if name == module {
                continue;
            }
            for (fname, (is_pub, sig)) in &export.functions {
                if (*is_pub || sig.is_synthesized()) && !sig.generic_params.is_empty() {
                    imported.insert((name.clone(), fname.clone()), sig.clone());
                }
            }
            for (ty, methods) in &export.methods_by_type {
                for m in methods {
                    let generic =
                        !m.impl_generic_params.is_empty() || !m.sig.generic_params.is_empty();
                    if m.is_pub && generic && m.function.is_none() {
                        let mut sig = m.sig.clone();
                        if let Some(trait_name) = &m.trait_name {
                            sig.name = trait_method_name(name, trait_name, &sig.name);
                        }
                        imported_methods.insert(
                            (ty.clone(), sig.name.clone()),
                            ImportedMethod {
                                module: name.clone(),
                                impl_params: m.impl_generic_params.clone(),
                                target: m.target_type.clone(),
                                sig,
                            },
                        );
                    }
                }
            }
        }
        let mut cx = Self {
            module: module.to_string(),
            imported,
            imported_methods,
            module_types,
            instances,
            foreign_structs: Vec::new(),
            foreign_enums: Vec::new(),
            impl_fns: Vec::new(),
        };
        cx.collect_foreign_types(exports);
        if !cx.instances.is_empty() {
            cx.collect_impl_fns(exports);
        }
        cx
    }

    fn collect_impl_fns<E: Borrow<ModuleExport>>(&mut self, exports: &HashMap<String, E>) {
        let mut found = Vec::new();
        for (name, export) in exports.iter().filter(|(name, _)| **name != self.module) {
            for m in export.borrow().methods_by_type.values().flatten() {
                if let (Some(function), Some(trait_name)) = (&m.function, &m.trait_name) {
                    found.push(MirImplFn {
                        method: trait_method_name(name, trait_name, &m.sig.name),
                        generic_params: m.impl_generic_params.clone(),
                        target_type: self.to_module_view(&m.target_type, name, &self.module),
                        module: Some(name.clone()),
                        function: function.clone(),
                    });
                }
            }
        }
        found.sort_by(|a, b| (&a.module, &a.function).cmp(&(&b.module, &b.function)));
        self.impl_fns = found;
    }

    /// Adds the implementations that `program` does not import but its instances can call.
    pub(crate) fn add_impl_fns(&self, program: &mut MirProgram) {
        for f in &self.impl_fns {
            let known = |g: &MirImplFn| (&g.module, &g.function) == (&f.module, &f.function);
            if !program.impl_fns.iter().any(known) {
                program.impl_fns.push(f.clone());
            }
        }
    }

    /// Adds the qualified definitions of other modules' types that the instances mention,
    /// following their fields and payloads.
    fn collect_foreign_types<E: Borrow<ModuleExport>>(&mut self, exports: &HashMap<String, E>) {
        let mut pending: Vec<Ty> = self
            .instances
            .iter()
            .flat_map(|i| i.type_args.iter().cloned())
            .collect();
        let mut seen = HashSet::new();
        while let Some(ty) = pending.pop() {
            let mut names = Vec::new();
            named_types(&ty, &mut names);
            for qualified in names {
                if !seen.insert(qualified.clone()) {
                    continue;
                }
                let Some((module, name)) = qualified.rsplit_once('.') else {
                    continue;
                };
                if module == self.module {
                    continue;
                }
                let Some(export) = exports.get(module).map(Borrow::borrow) else {
                    continue;
                };
                if let Some((_, s)) = export.structs.get(name) {
                    let mut s = s.clone();
                    s.name = qualified.clone();
                    for field in &mut s.fields {
                        field.ty = self.to_module_view(&field.ty, module, &self.module);
                    }
                    pending.extend(s.fields.iter().map(|f| f.ty.clone()));
                    self.foreign_structs.push(s);
                } else if let Some((_, e)) = export.enums.get(name) {
                    let mut e = e.clone();
                    e.name = qualified.clone();
                    for variant in &mut e.variants {
                        match &mut variant.kind {
                            HirEnumVariantKind::Unit => {}
                            HirEnumVariantKind::Tuple(tys) => {
                                for t in tys {
                                    *t = self.to_module_view(t, module, &self.module);
                                    pending.push(t.clone());
                                }
                            }
                            HirEnumVariantKind::Struct(fields) => {
                                for f in fields {
                                    f.ty = self.to_module_view(&f.ty, module, &self.module);
                                    pending.push(f.ty.clone());
                                }
                            }
                        }
                    }
                    self.foreign_enums.push(e);
                }
            }
        }
    }

    /// Appends the foreign type definitions the instances need to `structs` and `enums`.
    pub(crate) fn add_foreign_types(&self, structs: &mut Vec<HirStruct>, enums: &mut Vec<HirEnum>) {
        for s in &self.foreign_structs {
            if !structs.iter().any(|d| d.name == s.name) {
                structs.push(s.clone());
            }
        }
        for e in &self.foreign_enums {
            if !enums.iter().any(|d| d.name == e.name) {
                enums.push(e.clone());
            }
        }
    }

    /// `ty` as module `to` spells it, given how module `from` spells it.
    fn to_module_view(&self, ty: &Ty, from: &str, to: &str) -> Ty {
        let from_types = self.module_types.get(from);
        let to_types = self.module_types.get(to);
        map_named(ty, &|name| {
            let qualified = if from_types.is_some_and(|t| t.contains(name)) {
                format!("{from}.{name}")
            } else {
                name.to_string()
            };
            match qualified.strip_prefix(to).and_then(|r| r.strip_prefix('.')) {
                Some(local) if to_types.is_some_and(|t| t.contains(local)) => local.to_string(),
                _ => qualified,
            }
        })
    }

    /// Resolves the instance a call `module.name(args) -> ret` needs, if the callee is generic.
    fn instance_for(
        &self,
        module: &str,
        name: &str,
        arg_tys: &[&Ty],
        ret: &Ty,
    ) -> Option<GenericInstance> {
        let sig = self.imported.get(&(module.to_string(), name.to_string()))?;
        self.instance_of(
            sig,
            &sig.generic_params,
            HashMap::new(),
            module,
            None,
            arg_tys,
            ret,
        )
    }

    /// Resolves the instance a call `receiver.name(args) -> ret` needs, if the method is a
    /// generic method of another module's type.
    fn method_instance_for(
        &self,
        receiver: &Ty,
        name: &str,
        arg_tys: &[&Ty],
        ret: &Ty,
    ) -> Option<GenericInstance> {
        let ty = receiver.named_type_name()?;
        let m = self
            .imported_methods
            .get(&(ty.to_string(), name.to_string()))?;
        let own_ty = ty.strip_prefix(m.module.as_str())?.strip_prefix('.')?;
        let mut subst = HashMap::new();
        unify(&m.target, receiver, &m.impl_params, &mut subst);
        let params: Vec<String> = m
            .impl_params
            .iter()
            .chain(&m.sig.generic_params)
            .cloned()
            .collect();
        self.instance_of(
            &m.sig,
            &params,
            subst,
            &m.module,
            Some(own_ty.to_string()),
            arg_tys,
            ret,
        )
    }

    /// The instance that evaluates invariant `index` of another module's record type, if its
    /// function has type parameters.
    fn invariant_instance(
        &self,
        def: &HirStruct,
        record: &Ty,
        index: usize,
    ) -> Option<GenericInstance> {
        let (module, name) = def.name.rsplit_once('.')?;
        let template = invariant_fn(name, index);
        let sig = self.imported.get(&(module.to_string(), template.clone()))?;
        let type_args = type_args(def, record, &sig.generic_params);
        Some(GenericInstance {
            module: module.to_string(),
            template,
            receiver: None,
            type_args: type_args
                .iter()
                .map(|ty| self.to_module_view(ty, &self.module, module))
                .collect(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn instance_of(
        &self,
        sig: &FnSig,
        generics: &[String],
        mut subst: HashMap<String, Ty>,
        module: &str,
        receiver: Option<String>,
        arg_tys: &[&Ty],
        ret: &Ty,
    ) -> Option<GenericInstance> {
        let params = sig.params.iter().filter(|p| !p.is_self);
        for (param, arg) in params.zip(arg_tys) {
            unify(&param.ty, arg, generics, &mut subst);
        }
        unify(&sig.return_type, ret, generics, &mut subst);
        let type_args = generics
            .iter()
            .map(|g| {
                let ty = subst.get(g)?;
                Some(self.to_module_view(ty, &self.module, module))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(GenericInstance {
            module: module.to_string(),
            template: sig.name.clone(),
            receiver,
            type_args,
        })
    }
}

/// A method of another module's type that needs specializing.
#[derive(Clone, Debug)]
struct ImportedMethod {
    /// The defining module.
    module: String,
    /// The impl's type parameters; the instance's type arguments start with them.
    impl_params: Vec<String>,
    /// The impl's target type, as the export spells it.
    target: Ty,
    sig: FnSig,
}

/// Every named type `ty` mentions, outermost first.
fn named_types(ty: &Ty, out: &mut Vec<String>) {
    match ty {
        Ty::Named { name, args } => {
            out.push(name.clone());
            for a in args {
                named_types(a, out);
            }
        }
        Ty::List(inner) | Ty::Optional(inner) | Ty::Mut(inner) => named_types(inner, out),
        Ty::Map { key, value } => {
            named_types(key, out);
            named_types(value, out);
        }
        Ty::Tuple(elems) => elems.iter().for_each(|e| named_types(e, out)),
        Ty::Result { ok, err } => {
            named_types(ok, out);
            named_types(err, out);
        }
        Ty::Fn { params, ret } => {
            params.iter().for_each(|p| named_types(p, out));
            named_types(ret, out);
        }
        _ => {}
    }
}

/// `ty` with every named type renamed by `rename`.
fn map_named(ty: &Ty, rename: &dyn Fn(&str) -> String) -> Ty {
    let m = |t: &Ty| Box::new(map_named(t, rename));
    match ty {
        Ty::Named { name, args } => Ty::Named {
            name: rename(name),
            args: args.iter().map(|a| map_named(a, rename)).collect(),
        },
        Ty::List(inner) => Ty::List(m(inner)),
        Ty::Optional(inner) => Ty::Optional(m(inner)),
        Ty::Mut(inner) => Ty::Mut(m(inner)),
        Ty::Map { key, value } => Ty::Map {
            key: m(key),
            value: m(value),
        },
        Ty::Tuple(elems) => Ty::Tuple(elems.iter().map(|e| map_named(e, rename)).collect()),
        Ty::Result { ok, err } => Ty::Result {
            ok: m(ok),
            err: m(err),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params.iter().map(|p| map_named(p, rename)).collect(),
            ret: m(ret),
        },
        other => other.clone(),
    }
}

/// Binds the generic parameters in `pattern` to the matching parts of `concrete`.
fn unify(pattern: &Ty, concrete: &Ty, generics: &[String], subst: &mut HashMap<String, Ty>) {
    match (pattern, concrete) {
        (Ty::Named { name, args }, _) if args.is_empty() && generics.contains(name) => {
            if *concrete != Ty::Error {
                subst
                    .entry(name.clone())
                    .or_insert_with(|| concrete.clone());
            }
        }
        (Ty::Named { name, args }, Ty::Named { name: cn, args: ca }) if name == cn => {
            for (p, c) in args.iter().zip(ca) {
                unify(p, c, generics, subst);
            }
        }
        (Ty::List(p), Ty::List(c))
        | (Ty::Optional(p), Ty::Optional(c))
        | (Ty::Mut(p), Ty::Mut(c)) => {
            unify(p, c, generics, subst);
        }
        (Ty::Map { key, value }, Ty::Map { key: ck, value: cv }) => {
            unify(key, ck, generics, subst);
            unify(value, cv, generics, subst);
        }
        (Ty::Tuple(ps), Ty::Tuple(cs)) => {
            for (p, c) in ps.iter().zip(cs) {
                unify(p, c, generics, subst);
            }
        }
        (Ty::Result { ok, err }, Ty::Result { ok: co, err: ce }) => {
            unify(ok, co, generics, subst);
            unify(err, ce, generics, subst);
        }
        (
            Ty::Fn { params, ret },
            Ty::Fn {
                params: cp,
                ret: cr,
            },
        ) => {
            for (p, c) in params.iter().zip(cp) {
                unify(p, c, generics, subst);
            }
            unify(ret, cr, generics, subst);
        }
        _ => {}
    }
}

/// The roots for this module's requested instances.
pub(crate) fn instance_roots(program: &MirProgram, cx: &CrossModuleGenerics) -> Vec<InstanceRoot> {
    let generic = |f: &crate::mir::MirFn, i: &GenericInstance| {
        f.sig.name == i.template
            && !f.sig.generic_params.is_empty()
            && f.sig.generic_params.len() == i.type_args.len()
    };
    cx.instances
        .iter()
        .filter(|i| i.module == cx.module)
        .filter_map(|i| {
            let template = match &i.receiver {
                None => {
                    RootTemplate::Function(program.functions.iter().find(|f| generic(f, i))?.sig.id)
                }
                Some(ty) => program.impls.iter().enumerate().find_map(|(imp, block)| {
                    if block.target_type.named_type_name() != Some(ty.as_str()) {
                        return None;
                    }
                    let meth = block.methods.iter().position(|m| {
                        let count = block.generic_params.len() + m.sig.generic_params.len();
                        m.sig.name == i.template && count > 0 && count == i.type_args.len()
                    })?;
                    Some(RootTemplate::Method { imp, meth })
                })?,
            };
            Some(InstanceRoot {
                template,
                type_args: i.type_args.clone(),
                name: i.export_name(),
            })
        })
        .collect()
}

/// A generic template to instantiate under a fixed name.
pub(crate) enum RootTemplate {
    Function(FnId),
    Method { imp: usize, meth: usize },
}

/// An instance another module requested: its template, type arguments and name.
pub(crate) struct InstanceRoot {
    pub(crate) template: RootTemplate,
    pub(crate) type_args: Vec<Ty>,
    pub(crate) name: String,
}

/// Renames calls to other modules' generic functions in concrete bodies to their instances and
/// returns the instances they need, and the first call that needs endless ones.
pub(crate) fn rewrite_imported_generic_calls(
    program: &mut MirProgram,
    cx: &CrossModuleGenerics,
) -> (Vec<GenericInstance>, Option<EndlessInstances>) {
    let mut requests = Vec::new();
    let mut endless = None;
    if cx.imported.is_empty() && cx.imported_methods.is_empty() {
        return (requests, endless);
    }
    let structs = program.imported_structs.clone();
    let mut records = GenericRecords::new(structs.iter());
    let mut invariant_fns = std::mem::take(&mut program.invariant_fns);
    let mut visit = |expr: &mut MirExpr| {
        for (record, def) in records.find(&expr.ty) {
            let names = (0..def.invariants.len()).map(|index| {
                let Some(instance) = cx.invariant_instance(def, &record, index) else {
                    return invariant_fn(&def.name, index);
                };
                let name = format!("{}.{}", instance.module, instance.export_name());
                if !requests.contains(&instance) {
                    requests.push(instance);
                }
                name
            });
            invariant_fns.insert(record.to_string(), names.collect());
        }
        let ret = expr.ty.clone();
        let MirExprKind::Call { callee, args } = &mut expr.kind else {
            return;
        };
        let arg_tys: Vec<&Ty> = args.iter().map(|a| &a.expr.ty).collect();
        let (instance, name) = match callee {
            MirCallee::ImportedFunction { module, name } => {
                (cx.instance_for(module, name, &arg_tys, &ret), name)
            }
            MirCallee::Method {
                receiver, method, ..
            } => (
                cx.method_instance_for(&receiver.ty, method, &arg_tys, &ret),
                method,
            ),
            _ => return,
        };
        if let Some(instance) = instance {
            if exceeds_limits(&instance.type_args) {
                endless.get_or_insert_with(|| EndlessInstances {
                    function: crate::source_method_name(name).to_string(),
                    span: expr.span,
                });
                return;
            }
            *name = instance.export_name();
            if !requests.contains(&instance) {
                requests.push(instance);
            }
        }
    };
    for f in &mut program.functions {
        if f.sig.generic_params.is_empty() {
            walk_block(&mut f.body, &mut visit);
        }
    }
    for imp in &mut program.impls {
        if !imp.generic_params.is_empty() {
            continue;
        }
        for m in &mut imp.methods {
            if m.sig.generic_params.is_empty() {
                walk_block(&mut m.body, &mut visit);
            }
        }
    }
    for t in &mut program.tests {
        walk_block(&mut t.body, &mut visit);
    }
    program.invariant_fns = invariant_fns;
    (requests, endless)
}

/// Visits every expression in `block`, operands first.
pub fn walk_block(block: &mut MirBlock, visit: &mut dyn FnMut(&mut MirExpr)) {
    for stmt in &mut block.stmts {
        match stmt {
            MirStmt::Let { value, .. }
            | MirStmt::Defer { body: value, .. }
            | MirStmt::Expr(value) => {
                walk_expr(value, visit);
            }
            MirStmt::Assign { target, value, .. } => {
                walk_expr(target, visit);
                walk_expr(value, visit);
            }
            MirStmt::Return { value: Some(v), .. } => walk_expr(v, visit),
            MirStmt::Assert {
                condition, message, ..
            } => {
                walk_expr(condition, visit);
                if let Some(m) = message {
                    walk_expr(m, visit);
                }
            }
            MirStmt::While {
                condition, body, ..
            } => {
                walk_expr(condition, visit);
                walk_block(body, visit);
            }
            MirStmt::For { plan, body, .. } => {
                plan.visit_exprs_mut(|expr| walk_expr(expr, visit));
                walk_block(body, visit);
            }
            MirStmt::Const(_) | MirStmt::Return { value: None, .. } => {}
        }
    }
    if let Some(tail) = &mut block.tail_expr {
        walk_expr(tail, visit);
    }
}

pub(crate) fn walk_expr(expr: &mut MirExpr, visit: &mut dyn FnMut(&mut MirExpr)) {
    match &mut expr.kind {
        MirExprKind::Call { callee, args } => {
            for a in args.iter_mut() {
                walk_expr(&mut a.expr, visit);
            }
            if let MirCallee::Method {
                receiver: inner, ..
            }
            | MirCallee::BuiltinFloatUnary(_, inner)
            | MirCallee::BuiltinFloatMinMax {
                receiver: inner, ..
            }
            | MirCallee::Dynamic(inner) = callee
            {
                walk_expr(inner, visit);
            }
        }
        MirExprKind::StringInterp(parts) => {
            for p in parts {
                if let MirStringPart::Expr { expr: inner, .. } = p {
                    walk_expr(inner, visit);
                }
            }
        }
        MirExprKind::ListLit(elems) | MirExprKind::TupleLit(elems) => {
            elems.iter_mut().for_each(|e| walk_expr(e, visit));
        }
        MirExprKind::MapLit(entries) => {
            for e in entries {
                walk_expr(&mut e.key, visit);
                walk_expr(&mut e.value, visit);
            }
        }
        MirExprKind::StructLit { fields, .. } => {
            fields
                .iter_mut()
                .for_each(|f| walk_expr(&mut f.value, visit));
        }
        MirExprKind::Lambda { body, .. }
        | MirExprKind::Unary { operand: body, .. }
        | MirExprKind::Try(body)
        | MirExprKind::Old { inner: body, .. } => walk_expr(body, visit),
        MirExprKind::Binary { left, right, .. } => {
            walk_expr(left, visit);
            walk_expr(right, visit);
        }
        MirExprKind::Field { base, .. } => walk_expr(base, visit),
        MirExprKind::Index { base, index } => {
            walk_expr(base, visit);
            walk_expr(index, visit);
        }
        MirExprKind::Match { scrutinee, arms } => {
            walk_expr(scrutinee, visit);
            for a in arms {
                if let Some(g) = &mut a.guard {
                    walk_expr(g, visit);
                }
                walk_expr(&mut a.body, visit);
            }
        }
        MirExprKind::If {
            condition,
            then_branch,
            else_branch,
        } => {
            walk_expr(condition, visit);
            walk_block(then_branch, visit);
            if let Some(eb) = else_branch {
                walk_expr(eb, visit);
            }
        }
        MirExprKind::Block(b) | MirExprKind::AsyncBlock(b) => walk_block(b, visit),
        _ => {}
    }
    visit(expr);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_names_are_symbol_safe_and_injective() {
        let named = |name: &str| Ty::Named {
            name: name.to_string(),
            args: Vec::new(),
        };
        let a = GenericInstance {
            module: "gui.ui".into(),
            template: "text".into(),
            receiver: None,
            type_args: vec![named("app.Msg")],
        };
        let b = GenericInstance {
            type_args: vec![named("app_2eMsg")],
            ..a.clone()
        };
        let name = a.export_name();
        assert_eq!(name, "text$app_2eMsg");
        assert_ne!(name, b.export_name());
        assert!(
            name.trim_start_matches("text$")
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        );
        assert!(is_cross_module_instance(&name));
        assert!(!is_cross_module_instance("$closure$1"));
    }
}
