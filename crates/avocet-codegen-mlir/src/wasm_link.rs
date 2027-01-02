//! Links the modules of a program into one for `wasm32-wasip2` (DESIGN-CG-005).
//!
//! A component has no other object to resolve a call to, so the entry module's program takes the
//! bodies it reaches in the other modules. Each keeps the name importers call it by
//! (`module.fn`, `module.Type.method`), and its types are spelled as the entry module sees them.
//! Only the entry module's public declarations stay public, so the WIT interface is its own.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use avocet_hir::Ty;
use avocet_mir::invariants::check_exported_parameters;
use avocet_mir::project_types::{foreign_types, local_types, qualify_ty_for_module};
use avocet_mir::value_eq_glue::eq_function_name;
use avocet_mir::{
    MirBlock, MirCfgBody, MirFn, MirImpl, MirInst, MirOperand, MirProgram, MirRvalue,
    for_each_operand_mut,
};

use crate::dialect::{MlirAttr, MlirFunc, MlirOp};
use crate::{MlirLowerOptions, lower, wasm_emit};

/// The entry module's program with the bodies of other modules it reaches.
pub struct WasmLinked {
    pub program: MirProgram,
    /// The linked functions of other modules.
    pub imported: Vec<LinkedFn>,
}

/// A function of another module in a [`WasmLinked`] program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedFn {
    /// Its name in the linked program.
    pub name: String,
    /// The index of its module.
    pub module: usize,
    /// The name of its body in that module.
    pub original: String,
}

/// Links `modules[entry]` with the functions and methods it reaches in the other `modules`.
pub fn link_wasm_modules(
    entry: usize,
    modules: &[(&str, &MirProgram)],
) -> Result<WasmLinked, String> {
    let mut entry_program = modules[entry].1.clone();
    avocet_mir::call_site::assign_module_number(&mut entry_program, entry + 1);
    // Another module's constants become literals: their names mean nothing in the entry module.
    let prepared: Vec<Option<MirProgram>> = modules
        .iter()
        .enumerate()
        .map(|(module, (_, mir))| {
            (module != entry).then(|| {
                let mut mir = (*mir).clone();
                avocet_mir::call_site::assign_module_number(&mut mir, module + 1);
                lower::inline_program_consts(&mut mir);
                mir
            })
        })
        .collect();
    let modules: Vec<(&str, &MirProgram)> = modules
        .iter()
        .zip(&prepared)
        .enumerate()
        .map(|(index, ((name, _), prepared))| {
            (
                *name,
                prepared.as_ref().unwrap_or_else(|| {
                    debug_assert_eq!(index, entry);
                    &entry_program
                }),
            )
        })
        .collect();
    let modules = modules.as_slice();
    avocet_mir::call_site::verify_project(modules)?;
    let mut program = modules[entry].1.clone();
    check_exported_parameters(&mut program);
    let (structs, enums) = foreign_types(entry, modules);
    for s in structs {
        if !program.imported_structs.iter().any(|d| d.name == s.name) {
            program.imported_structs.push(s);
        }
    }
    for e in enums {
        if !program.imported_enums.iter().any(|d| d.name == e.name) {
            program.imported_enums.push(e);
        }
    }
    // Library records such as `std.url.Url` have the same name in every module. One that only
    // another module uses is not part of the interface.
    for (_, mir) in modules {
        for s in &mir.imported_structs {
            if avocet_mir::project_types::is_runtime_record(&s.name)
                && !program.imported_structs.iter().any(|d| d.name == s.name)
            {
                let mut s = s.clone();
                s.is_pub = false;
                program.imported_structs.push(s);
            }
        }
    }

    let scopes: Vec<Scope> = (0..modules.len())
        .map(|module| Scope::new(module, entry, modules))
        .collect();
    // Keep the origins of constants in imported bodies: a linked function still uses the
    // call-site number assigned in its defining module.
    for (index, (name, mir)) in modules.iter().enumerate() {
        if let Some(source) = mir.source() {
            program
                .call_site_sources
                .insert((*name).to_string(), source.clone());
            for site in &mir.call_sites {
                program
                    .call_site_sources
                    .entry(site.module.clone())
                    .or_insert_with(|| source.clone());
            }
        }
        if index != entry {
            program.call_sites.extend(mir.call_sites.iter().cloned());
            for name in &mir.call_site_required {
                if let Some(linked) = scopes[index].names.get(name) {
                    program.call_site_required.insert(linked.clone());
                }
            }
        }
    }
    // Every method an importer can name, as `module.Type::method`.
    let methods: HashMap<&str, &str> = scopes
        .iter()
        .flat_map(|scope| &scope.methods)
        .map(|(key, name)| (key.as_str(), name.as_str()))
        .collect();

    for cfg in program
        .functions
        .iter_mut()
        .chain(program.impls.iter_mut().flat_map(|i| &mut i.methods))
        .map(|f| &mut f.cfg)
    {
        scopes[entry].resolve_calls(cfg, &methods);
    }
    let own: HashSet<String> = program
        .concrete_functions()
        .map(|f| f.cfg.name.clone())
        .collect();
    let mut names = own.clone();
    let mut imported = Vec::new();
    for (module, prepared) in prepared.iter().enumerate() {
        let Some(mir) = prepared else {
            continue;
        };
        let scope = &scopes[module];
        let mut link = |f: &MirFn, own: &str| -> Result<Option<MirFn>, String> {
            let name = scope.names[own].clone();
            if !names.insert(name.clone()) {
                // Modules that compare the same type each generate the same function.
                if name.starts_with("__eq$") {
                    return Ok(None);
                }
                return Err(format!("two functions are named '{name}'"));
            }
            imported.push(LinkedFn {
                name: name.clone(),
                module,
                original: f.cfg.name.clone(),
            });
            let mut f = f.clone();
            f.sig.name.clone_from(&name);
            f.sig.is_pub = false;
            for param in &mut f.sig.params {
                param.ty = scope.ty(&param.ty);
            }
            f.sig.return_type = scope.ty(&f.sig.return_type);
            // The CFG is what WASM lowers.
            f.body = MirBlock {
                stmts: Vec::new(),
                tail_expr: None,
                ..f.body
            };
            scope.rename_types(&mut f.cfg);
            scope.resolve_calls(&mut f.cfg, &methods);
            f.cfg.name = name;
            Ok(Some(f))
        };
        for f in mir
            .functions
            .iter()
            .filter(|f| f.sig.generic_params.is_empty())
        {
            program.functions.extend(link(f, &f.cfg.name)?);
        }
        for imp in mir.impls.iter().filter(|i| i.generic_params.is_empty()) {
            let mut linked = Vec::new();
            for m in imp
                .methods
                .iter()
                .filter(|m| m.sig.generic_params.is_empty())
            {
                let method = m.sig.name.clone();
                if let Some(mut m) = link(m, &body_name(imp, m))? {
                    m.sig.name = method;
                    linked.push(m);
                }
            }
            program.impls.push(MirImpl {
                generic_params: Vec::new(),
                trait_id: imp.trait_id,
                trait_name: imp.trait_name.clone(),
                target_type: scope.ty(&imp.target_type),
                methods: linked,
                span: imp.span,
            });
        }
    }

    let reached = reached_functions(&program, own);
    let keep = |f: &MirFn| !f.sig.generic_params.is_empty() || reached.contains(&f.cfg.name);
    program.functions.retain(keep);
    for imp in &mut program.impls {
        if imp.generic_params.is_empty() {
            imp.methods.retain(keep);
        }
    }
    imported.retain(|f| reached.contains(&f.name));
    Ok(WasmLinked { program, imported })
}

/// The functions that calls lead to from `roots`. Lowering resolves the receiver of each method
/// call, so the lowered program is what shows them.
fn reached_functions(program: &MirProgram, roots: HashSet<String>) -> HashSet<String> {
    fn calls(ops: &[MlirOp], out: &mut Vec<String>) {
        for op in ops {
            match op {
                MlirOp::FuncCall { callee, .. } => out.push(callee.clone()),
                // Such as the equality function of a Map's values.
                MlirOp::AvocetGeneric { attrs, .. } => {
                    out.extend(attrs.iter().filter_map(|(_, attr)| match attr {
                        MlirAttr::Str(text) => Some(text.clone()),
                        _ => None,
                    }));
                }
                _ => {}
            }
            wasm_emit::for_each_region(op, |ops| calls(ops, out));
        }
    }
    let options = MlirLowerOptions {
        module_name: "link".to_string(),
        include_tests: false,
    };
    let module = lower::lower_mir_for_wasm(program, &options);
    let functions: HashMap<&str, &MlirFunc> = module
        .functions
        .iter()
        .map(|f| (f.name.as_str(), f))
        .collect();
    let mut pending: Vec<&MlirFunc> = roots
        .iter()
        .filter_map(|name| functions.get(name.as_str()).copied())
        .collect();
    let mut reached = roots;
    while let Some(f) = pending.pop() {
        let mut callees = Vec::new();
        for block in &f.blocks {
            calls(&block.ops, &mut callees);
        }
        for callee in callees {
            if let Some(f) = functions.get(callee.as_str())
                && reached.insert(callee)
            {
                pending.push(f);
            }
        }
    }
    reached
}

/// The name of the body of a method, unique in its module.
fn body_name<'a>(imp: &MirImpl, m: &'a MirFn) -> Cow<'a, str> {
    if m.cfg.name == m.sig.name {
        Cow::Owned(format!("{}.{}", imp.target_type, m.sig.name))
    } else {
        Cow::Borrowed(&m.cfg.name)
    }
}

/// How one module's names read in the linked program.
struct Scope<'a> {
    module: &'a str,
    entry: &'a str,
    /// The types the module and the entry module define.
    local: HashSet<&'a str>,
    entry_local: HashSet<&'a str>,
    is_entry: bool,
    /// The concrete functions and methods of the module: body name to linked name.
    names: HashMap<String, String>,
    /// `module.Type::method`, as importers call the method, to its linked name.
    methods: Vec<(String, String)>,
}

impl<'a> Scope<'a> {
    fn new(module: usize, entry: usize, modules: &[(&'a str, &'a MirProgram)]) -> Self {
        let (name, mir) = modules[module];
        let mut scope = Self {
            module: name,
            entry: modules[entry].0,
            local: local_types(mir),
            entry_local: local_types(modules[entry].1),
            is_entry: module == entry,
            names: HashMap::new(),
            methods: Vec::new(),
        };
        for f in mir
            .functions
            .iter()
            .filter(|f| f.sig.generic_params.is_empty())
        {
            let own = &f.cfg.name;
            let linked = if scope.is_entry {
                own.clone()
            } else if let Some(param) = f.cfg.params.first().filter(|_| own.starts_with("__eq$")) {
                // Backends derive this name from the compared type.
                eq_function_name(&scope.ty(&param.ty))
            } else {
                format!("{name}.{own}")
            };
            scope.names.insert(own.clone(), linked);
        }
        for imp in mir.impls.iter().filter(|i| i.generic_params.is_empty()) {
            let target = scope.ty(&imp.target_type);
            for m in imp
                .methods
                .iter()
                .filter(|m| m.sig.generic_params.is_empty())
            {
                let linked = if scope.is_entry {
                    m.cfg.name.clone()
                } else {
                    format!("{target}.{}", m.sig.name)
                };
                if let Some(ty) = target.named_type_name() {
                    scope
                        .methods
                        .push((format!("{ty}::{}", m.sig.name), linked.clone()));
                }
                // Method body names are qualified by their receiver within the module.
                scope.names.insert(body_name(imp, m).into_owned(), linked);
            }
        }
        scope
    }

    fn ty(&self, ty: &Ty) -> Ty {
        qualify_ty_for_module(ty, self.module, &self.local, self.entry, &self.entry_local)
    }

    /// `path` (`Type`, `Type.Variant` or `module.Type.Variant`) as the entry module spells it.
    fn path(&self, path: &str) -> String {
        let root = |path: &str| path.split(['.', '<']).next().unwrap_or(path).to_string();
        if !self.is_entry && self.local.contains(root(path).as_str()) {
            return format!("{}.{path}", self.module);
        }
        match path
            .strip_prefix(self.entry)
            .and_then(|p| p.strip_prefix('.'))
        {
            Some(own) if self.entry_local.contains(root(own).as_str()) => own.to_string(),
            _ => path.to_string(),
        }
    }

    /// Spells every type of `cfg` as the entry module does.
    fn rename_types(&self, cfg: &mut MirCfgBody) {
        cfg.return_type = self.ty(&cfg.return_type);
        cfg.params.iter_mut().for_each(|p| p.ty = self.ty(&p.ty));
        cfg.locals.iter_mut().for_each(|l| l.ty = self.ty(&l.ty));
        cfg.temps.iter_mut().for_each(|t| t.ty = self.ty(&t.ty));
        for inst in cfg.blocks.iter_mut().flat_map(|bb| &mut bb.insts) {
            match inst {
                MirInst::Dup { ty, .. }
                | MirInst::Drop { ty, .. }
                | MirInst::MakeUnique { ty, .. }
                | MirInst::PromoteAtomic { ty, .. }
                | MirInst::FfiPin { ty, .. }
                | MirInst::FfiUnpin { ty, .. } => *ty = self.ty(ty),
                MirInst::CompoundAssign {
                    place_ty,
                    operand_ty,
                    ..
                } => {
                    *place_ty = self.ty(place_ty);
                    *operand_ty = self.ty(operand_ty);
                }
                MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. } => match rvalue {
                    MirRvalue::StructInit { type_name, .. }
                    | MirRvalue::StackStructInit { type_name, .. }
                    | MirRvalue::AllocAt { type_name, .. }
                    | MirRvalue::DropReuse { type_name, .. } => *type_name = self.path(type_name),
                    _ => {}
                },
                _ => {}
            }
        }
        for_each_operand_mut(cfg, &mut |op| {
            if let MirOperand::EnumVariant { name, .. } = op {
                *name = self.path(name);
            }
        });
    }

    /// Names the callee of every call of `cfg` as the linked program does.
    fn resolve_calls(&self, cfg: &mut MirCfgBody, methods: &HashMap<&str, &str>) {
        let locals: HashSet<String> = cfg.locals.iter().map(|l| l.name.clone()).collect();
        for inst in cfg.blocks.iter_mut().flat_map(|bb| &mut bb.insts) {
            let (MirInst::Assign { rvalue, .. } | MirInst::Eval { rvalue, .. }) = inst else {
                continue;
            };
            let MirRvalue::Call { callee, .. } = rvalue else {
                continue;
            };
            if let Some(target) = callee.strip_prefix("value.__closure$") {
                if let Some(linked) = self.names.get(target) {
                    *callee = format!("value.__closure${linked}");
                }
                continue;
            }
            if let Some(linked) = self.names.get(callee.as_str()) {
                callee.clone_from(linked);
            } else if callee.starts_with('.') {
                // Lowering resolves it by the type of the receiver.
            } else if let Some((ty, method)) = callee.split_once("::") {
                let key = format!("{}::{method}", self.path(ty));
                if let Some(linked) = methods.get(key.as_str()) {
                    *callee = (*linked).to_string();
                }
            } else if let Some(own) = callee
                .strip_prefix(self.entry)
                .and_then(|rest| rest.strip_prefix('.'))
                .filter(|own| !self.is_entry && !own.contains('.'))
            {
                *callee = own.to_string();
            } else if callee
                .split_once('.')
                .is_some_and(|(root, _)| !locals.contains(root))
            {
                // A constructor (`Shape.Circle`).
                *callee = self.path(callee);
            }
        }
    }
}

#[cfg(test)]
mod call_site_tests {
    use super::*;
    use avocet_diag::ByteSpan;
    use avocet_mir::call_site::CallSite;

    #[test]
    fn linking_preserves_positions_from_every_module() {
        let first = MirProgram {
            call_sites: vec![CallSite {
                id: 1,
                module: "first".into(),
                span: ByteSpan::new(4, 8),
            }],
            ..Default::default()
        };
        let second = MirProgram {
            call_sites: vec![CallSite {
                id: 1,
                module: "second".into(),
                span: ByteSpan::new(10, 14),
            }],
            ..Default::default()
        };
        let linked = link_wasm_modules(1, &[("first", &first), ("second", &second)]).unwrap();
        let sites = &linked.program.call_sites;
        assert_eq!(sites.len(), 2);
        assert!(sites.iter().any(|site| site.module == "first"
            && site.id == ((1 << 20) | 1)
            && site.span == ByteSpan::new(4, 8)));
        assert!(sites.iter().any(|site| site.module == "second"
            && site.id == ((2 << 20) | 1)
            && site.span == ByteSpan::new(10, 14)));
    }
}
