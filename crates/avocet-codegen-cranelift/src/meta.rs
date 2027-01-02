//! Program metadata, layout lookup, and native export selection shared by JIT and AOT.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use avocet_diag::ByteSpan;
use avocet_hir::{EnumId, HirEnum, HirEnumVariantKind, HirStruct, Ty};
use avocet_mir::{MirFn, MirProgram};
use cranelift_module::FuncId;

use crate::support::ffi::ForeignFnTable;
use crate::support::{ownership as jit_ownership, project as jit_project, task as jit_task};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeExport {
    pub return_type: Ty,
    pub owned_params: Vec<bool>,
}

/// Metadata table for struct/enum layouts and compiled impl methods shared across the module.
pub(crate) struct ProgramMeta<'a> {
    pub(crate) gpu_sites: HashMap<ByteSpan, (usize, &'a [usize])>,
    pub(crate) structs: &'a [HirStruct],
    pub(crate) struct_by_name: HashMap<String, usize>,
    pub(crate) enums: &'a [HirEnum],
    pub(crate) enum_by_name: HashMap<String, usize>,
    /// `(type_name, method_name) -> (FuncId, return_ty, is_mut_self)`
    pub(crate) methods: HashMap<(String, String), (FuncId, Ty, bool)>,
    /// Cross-module imported functions: `(module_name, fn_name) -> FuncId`
    pub(crate) imported_fns: Cow<'a, HashMap<(String, String), FuncId>>,
    pub(crate) fn_ids: Vec<Option<FuncId>>,
    /// C functions imported through `use c` (Week 42).
    pub(crate) foreign_fns: ForeignFnTable,
    /// Functions emitted from ownership-annotated CFG MIR (filled by [`Self::select_owned_cfg`]).
    pub(crate) owned_cfg_fns: HashSet<FuncId>,
    /// Functions a native CFG body may call: `name -> (FuncId, return type)`.
    pub(crate) cfg_callees: HashMap<String, (FuncId, Ty)>,
    /// Per function index: which parameters Perceus made `owned` heap parameters. The callee
    /// consumes such an argument, so a tree-MIR caller passes it a reference of its own.
    pub(crate) owned_params: Vec<Vec<bool>>,
    /// The same for impl methods, by `(type name, method name)`; the receiver comes first.
    pub(crate) owned_method_params: HashMap<(String, String), Vec<bool>>,
    /// Functions of modules compiled earlier that follow the native calling convention (see
    /// [`ProgramMeta::native_exports`]), by their call spelling `module.fn`, with their return
    /// types. Native bodies of this module may call them.
    pub(crate) imported_native: Cow<'a, HashMap<String, NativeExport>>,
    pub(crate) owned_imports: &'a std::collections::BTreeSet<String>,
    /// Local and imported callees that accept the hidden `$call_site` argument (RFC-0026).
    pub(crate) call_site_callees: HashSet<String>,
    pub(crate) release_planner: avocet_mir::ReleasePlanner<'a>,
}

impl<'a> ProgramMeta<'a> {
    pub(crate) fn set_call_site_callees(&mut self, mir: &MirProgram) {
        self.call_site_callees.clear();
        self.call_site_callees
            .extend(mir.call_site_required.iter().cloned());
        self.call_site_callees
            .extend(mir.call_site_imports.iter().cloned());
    }

    pub(crate) fn takes_call_site(&self, callee: &str) -> bool {
        self.call_site_callees.contains(callee)
            || jit_task::closure_call(callee)
                .is_some_and(|(_, target)| self.call_site_callees.contains(target))
    }
    pub(crate) fn plan_release(
        &self,
        ty: &Ty,
    ) -> Result<avocet_mir::ReleasePlan, avocet_mir::UnsupportedRelease> {
        self.release_planner.plan(ty)
    }

    pub(crate) fn layouts(&self) -> &avocet_hir::ValueLayouts<'a> {
        self.release_planner.layouts()
    }

    pub(crate) fn can_call_native_import(&self, name: &str) -> bool {
        self.imported_native.get(name).is_some_and(|export| {
            !export.owned_params.contains(&true) || self.owned_imports.contains(name)
        })
    }

    /// Return type of an imported native function or method callable from native CFG bodies.
    pub(crate) fn native_import_return_type(&self, spelling: &str) -> Option<&Ty> {
        let export = self.imported_native.get(spelling)?;
        if export.owned_params.contains(&true) && !self.owned_imports.contains(spelling) {
            return None;
        }
        if let Some((type_name, method)) = spelling.split_once("::") {
            self.methods
                .contains_key(&(type_name.to_string(), method.to_string()))
                .then_some(&export.return_type)
        } else if let Some((module, name)) = spelling.rsplit_once('.') {
            self.imported_fns
                .contains_key(&(module.to_string(), name.to_string()))
                .then_some(&export.return_type)
        } else {
            None
        }
    }

    /// Chooses which concrete functions and impl methods take the native ownership-lowering
    /// CFG path. Generic templates keep CFGs typed by their parameters; `lower_and_check`
    /// rebuilt each specialization's CFG with concrete types before Perceus, so instances are
    /// candidates. Overloaded names are left out because a callee name must pick one body.
    pub(crate) fn select_owned_cfg(&mut self, functions: &[MirFn], impls: &[avocet_mir::MirImpl]) {
        self.select_owned_cfg_impl(functions, impls, true);
    }

    /// Like [`Self::select_owned_cfg`], leaving imported callees out of `self.cfg_callees`
    /// because selection-only callers only inspect this module's own functions and methods.
    pub(crate) fn select_owned_cfg_local(
        &mut self,
        functions: &[MirFn],
        impls: &[avocet_mir::MirImpl],
    ) {
        self.select_owned_cfg_impl(functions, impls, false);
    }

    fn select_owned_cfg_impl(
        &mut self,
        functions: &[MirFn],
        impls: &[avocet_mir::MirImpl],
        include_imported_callees: bool,
    ) {
        let owned_flags = |f: &MirFn| -> Vec<bool> {
            f.cfg
                .params
                .iter()
                .map(|p| {
                    p.ownership == avocet_mir::ParamOwnership::Owned && avocet_mir::needs_rc(&p.ty)
                })
                .collect()
        };
        let own_method_params: Vec<_> = impls
            .iter()
            .filter(|imp| imp.generic_params.is_empty())
            .flat_map(|imp| {
                let tname = target_type_name(&imp.target_type);
                imp.methods
                    .iter()
                    .map(move |m| ((tname.clone(), m.sig.name.clone()), owned_flags(m)))
            })
            .collect();
        // Methods of other modules' types (`jit_project::add_foreign_methods`) keep theirs.
        self.owned_method_params.extend(own_method_params);
        self.owned_params = functions.iter().map(owned_flags).collect();
        let mut candidates: Vec<(String, FuncId, &MirFn)> = Vec::new();
        for (idx, f) in functions.iter().enumerate() {
            if let Some(id) = self.fn_ids.get(idx).copied().flatten()
                && f.sig.generic_params.is_empty()
            {
                candidates.push((f.sig.name.clone(), id, f));
            }
        }
        for imp in impls.iter().filter(|imp| imp.generic_params.is_empty()) {
            let tname = target_type_name(&imp.target_type);
            // A specialized impl of a generic type (`Holder<i64>`) is called on receivers that
            // `specialize_cfg_records` typed by the instance name.
            let key_type = match &imp.target_type {
                Ty::Named { args, .. } if !args.is_empty() => imp.target_type.to_string(),
                _ => tname.clone(),
            };
            for m in imp
                .methods
                .iter()
                .filter(|m| m.sig.generic_params.is_empty())
            {
                if let Some(&(id, ..)) = self.methods.get(&(tname.clone(), m.sig.name.clone())) {
                    candidates.push((jit_ownership::method_key(&key_type, &m.sig.name), id, m));
                }
            }
        }
        let mut seen = HashMap::new();
        for (name, ..) in &candidates {
            *seen.entry(name.clone()).or_insert(0) += 1;
        }
        // Two trait impls on one type share a `methods` entry; skip such names too.
        let mut ids = HashMap::new();
        for (_, id, _) in &candidates {
            *ids.entry(*id).or_insert(0) += 1;
        }
        candidates.retain(|(name, id, _)| seen[name] == 1 && ids[id] == 1);
        let (selected, callees) =
            jit_ownership::owned_cfg_functions(&candidates, self, include_imported_callees);
        self.owned_cfg_fns = selected;
        self.cfg_callees = callees;
    }

    /// The functions of `module_name` that a native body in another module may call, by their
    /// call spelling `module.fn`. They return a value the caller owns, and an FBIP body can
    /// consume an argument when the caller transfers its reference.
    pub(crate) fn native_exports(
        &self,
        module_name: &str,
        mir: &MirProgram,
    ) -> HashMap<String, NativeExport> {
        let local_types = jit_project::local_types(mir);
        let qualify = |ty| jit_project::qualify_ty(ty, module_name, &local_types);
        mir.functions
            .iter()
            .zip(&self.fn_ids)
            .zip(&self.owned_params)
            .filter_map(|((f, id), owned)| {
                let id = (*id)?;
                let callable = self
                    .cfg_callees
                    .get(&f.sig.name)
                    .is_some_and(|(callee, _)| *callee == id);
                (callable && (f.sig.is_pub || f.sig.is_synthesized())).then(|| {
                    (
                        format!("{module_name}.{}", f.sig.name),
                        NativeExport {
                            return_type: qualify(&f.sig.return_type),
                            owned_params: owned.clone(),
                        },
                    )
                })
            })
            .chain(
                mir.impls
                    .iter()
                    .filter(|imp| imp.generic_params.is_empty())
                    .flat_map(|imp| imp.methods.iter().map(move |m| (imp, m)))
                    .filter_map(|(imp, m)| {
                        let tname = target_type_name(&imp.target_type);
                        let method = &m.sig.name;
                        let &(id, ref ret, _) =
                            self.methods.get(&(tname.clone(), method.clone()))?;
                        // A method of a type of this module, by the key an importer calls it with.
                        let local = !tname.contains('.')
                            && (self.struct_by_name.contains_key(&tname)
                                || self.enum_by_name.contains_key(&tname));
                        // A specialized impl (`Holder<i64>`) is selected by its instance name;
                        // importers call it as `m.Holder::get$i64`, whose suffix names the instance.
                        let key_type = match &imp.target_type {
                            Ty::Named { args, .. } if !args.is_empty() => {
                                imp.target_type.to_string()
                            }
                            _ => tname.clone(),
                        };
                        let callable = self
                            .cfg_callees
                            .get(&jit_ownership::method_key(&key_type, method))
                            .is_some_and(|(callee, _)| *callee == id);
                        let owned = self
                            .owned_method_params
                            .get(&(tname.clone(), method.clone()))
                            .cloned()
                            .unwrap_or_default();
                        (local && callable).then(|| {
                            (
                                jit_ownership::method_key(
                                    &format!("{module_name}.{tname}"),
                                    method,
                                ),
                                NativeExport {
                                    return_type: qualify(ret),
                                    owned_params: owned,
                                },
                            )
                        })
                    }),
            )
            .collect()
    }

    pub(crate) fn struct_def(&self, ty: &Ty) -> Option<&'a HirStruct> {
        if let Ty::Named { name, .. } = ty {
            self.struct_by_name
                .get(name)
                .and_then(|&idx| self.structs.get(idx))
        } else {
            None
        }
    }

    /// The body size of the record or tuple type `record`.
    pub(crate) fn record_size(&self, record: &Ty) -> Result<usize, String> {
        avocet_hir::ValueLayouts::new(self.structs)
            .record_layout(record)
            .map(|layout| layout.size)
            .map_err(|e| format!("no layout for '{record}': {e}"))
    }

    /// The byte offset of field `index` in the body of the record or tuple type `record`.
    pub(crate) fn record_offset(&self, record: &Ty, index: usize) -> Result<i32, String> {
        avocet_hir::ValueLayouts::new(self.structs)
            .field_offset(record, index)
            .map(|offset| offset as i32)
            .map_err(|e| format!("no layout for field {index} of '{record}': {e}"))
    }

    pub(crate) fn struct_field_index(&self, name: &str, field: &str) -> Option<(usize, &'a Ty)> {
        let idx = *self.struct_by_name.get(name)?;
        let s = self.structs.get(idx)?;
        s.fields
            .iter()
            .enumerate()
            .find(|(_, f)| f.name == field)
            .map(|(i, f)| (i, &f.ty))
    }

    /// Byte offset and type of `field` in a value of type `record`.
    pub(crate) fn record_slot(&self, record: &Ty, field: &str) -> Option<(usize, Ty)> {
        match record {
            Ty::Tuple(elems) => {
                let idx = field.parse::<usize>().ok()?;
                let offset = avocet_hir::ValueLayouts::new(self.structs)
                    .field_offset(record, idx)
                    .ok()?;
                elems.get(idx).map(|ty| (offset, ty.clone()))
            }
            ty => {
                let (idx, _) = self.struct_field_index(&target_type_name(ty), field)?;
                let layouts = avocet_hir::ValueLayouts::new(self.structs);
                let offset = layouts.field_offset(ty, idx).ok()?;
                let field_ty = layouts.record_field_types(ty).ok()?.get(idx)?.clone();
                Some((offset, field_ty))
            }
        }
    }

    /// The heap box variant `tag` of the enum, `Optional` or `Result` type `ty` allocates.
    pub(crate) fn variant_box(&self, ty: &Ty, tag: usize) -> Option<avocet_mir::VariantBox> {
        match self.plan_release(ty).ok()?.root().release.clone() {
            avocet_mir::ReleaseClass::Variant { mut variants } if tag < variants.len() => {
                Some(variants.swap_remove(tag))
            }
            _ => None,
        }
    }

    pub(crate) fn enum_variant_tag(
        &self,
        enum_id: Option<EnumId>,
        enum_name: &str,
        variant: &str,
    ) -> Option<(i64, usize)> {
        // By name first: an enum of another module carries that module's id.
        let e = self
            .enum_by_name
            .get(enum_name)
            .and_then(|&idx| self.enums.get(idx))
            .or_else(|| enum_id.and_then(|eid| self.enums.get(eid.0)))?;
        e.variants
            .iter()
            .enumerate()
            .find(|(_, v)| v.name == variant)
            .map(|(i, v)| {
                let arity = match &v.kind {
                    HirEnumVariantKind::Unit => 0,
                    HirEnumVariantKind::Tuple(tys) => tys.len(),
                    HirEnumVariantKind::Struct(fields) => fields.len(),
                };
                (i as i64, arity)
            })
    }
}

/// Positions of `names`, by name.
pub(crate) fn index_by_name<'n>(names: impl Iterator<Item = &'n str>) -> HashMap<String, usize> {
    names.enumerate().map(|(i, n)| (n.to_string(), i)).collect()
}

pub(crate) fn target_type_name(ty: &Ty) -> String {
    match ty {
        Ty::Named { name, .. } => name.clone(),
        other => other.to_string(),
    }
}
