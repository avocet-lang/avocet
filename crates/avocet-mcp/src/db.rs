//! Incremental `salsa`-backed virtual buffer validation and symbol indexing pipeline.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use avocet_diag::{Diagnostic, SourceFile};
use avocet_hir::{
    Definition, HirProgram, ModuleExport, ModuleIndex, ModuleRegistry, build_module_index,
};
use avocet_mir::MirProgram;
use avocet_parser::Item;
use avocet_pkg::{ResolvedModule, ResolvedPackage, ResolvedWorkspace};
use salsa::Setter;

/// In-memory virtual `.avo` file tracked by `salsa`.
#[salsa::input]
pub struct VirtualFile {
    #[return_ref]
    pub path: String,
    #[return_ref]
    pub text: String,
    /// The module path other files `use` it by (`geo.acc`).
    #[return_ref]
    pub module: String,
}

/// Direct virtual-buffer dependencies for a [`VirtualFile`] (resolved from its `use` items).
#[salsa::input]
pub struct VirtualDeps {
    #[return_ref]
    pub imports: Vec<VirtualImport>,
    #[return_ref]
    pub errors: Vec<(String, String)>,
    /// `[native] include-dirs` of the file's workspace, searched for `use c` headers (NAT-4).
    #[return_ref]
    pub c_include_dirs: Vec<std::path::PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualImport {
    pub written: String,
    pub file: VirtualFile,
    pub deps: Option<VirtualDeps>,
}

pub struct PreparedPackageDeps {
    pub root: VirtualDeps,
    pub modules: Vec<(VirtualFile, VirtualDeps)>,
}

pub fn update_virtual_deps(
    db: &mut salsa::DatabaseImpl,
    cache: &mut HashMap<String, VirtualDeps>,
    file: VirtualFile,
    imports: Vec<VirtualImport>,
    errors: Vec<(String, String)>,
    c_include_dirs: Vec<std::path::PathBuf>,
) -> VirtualDeps {
    let key = file.path(db);
    if let Some(&existing) = cache.get(key) {
        if existing.imports(db) != &imports {
            existing.set_imports(db).to(imports);
        }
        if existing.errors(db) != &errors {
            existing.set_errors(db).to(errors);
        }
        if existing.c_include_dirs(db) != &c_include_dirs {
            existing.set_c_include_dirs(db).to(c_include_dirs);
        }
        existing
    } else {
        let key = key.clone();
        let deps = VirtualDeps::new(db, imports, errors, c_include_dirs);
        cache.insert(key, deps);
        deps
    }
}

/// Prepares scoped imports from editor buffers using the same resolver as the CLI.
pub fn prepare_package_deps(
    db: &mut salsa::DatabaseImpl,
    cache: &mut HashMap<String, VirtualDeps>,
    workspace: &ResolvedWorkspace,
    owner: &ResolvedPackage,
    file: VirtualFile,
    load: impl FnMut(&mut salsa::DatabaseImpl, ResolvedModule) -> Result<VirtualFile, String>,
) -> VirtualDeps {
    prepare_package_deps_all(db, cache, workspace, owner, file, load).root
}

/// Prepares package dependencies and returns the dependency inputs for the full import closure.
/// Uses Tarjan's strongly connected components so cyclic imports (including self-imports) are
/// recorded in `VirtualDeps.errors` instead of `VirtualDeps.imports`, keeping the Salsa input
/// graph acyclic and independent of which file the walk starts from.
pub fn prepare_package_deps_all(
    db: &mut salsa::DatabaseImpl,
    cache: &mut HashMap<String, VirtualDeps>,
    workspace: &ResolvedWorkspace,
    owner: &ResolvedPackage,
    file: VirtualFile,
    mut load: impl FnMut(&mut salsa::DatabaseImpl, ResolvedModule) -> Result<VirtualFile, String>,
) -> PreparedPackageDeps {
    struct OpenModule {
        file: VirtualFile,
        imports: Vec<(String, VirtualFile)>,
        errors: Vec<(String, String)>,
    }

    struct Project<'a, 'c, F> {
        workspace: &'a ResolvedWorkspace,
        cache: &'c mut HashMap<String, VirtualDeps>,
        visited: HashMap<VirtualFile, usize>,
        open: Vec<OpenModule>,
        prepared: HashMap<VirtualFile, VirtualDeps>,
        include_dirs: Vec<std::path::PathBuf>,
        load: F,
    }

    impl<'a, F> Project<'a, '_, F>
    where
        F: FnMut(&mut salsa::DatabaseImpl, ResolvedModule) -> Result<VirtualFile, String>,
    {
        fn prepare(
            &mut self,
            db: &mut salsa::DatabaseImpl,
            owner: &ResolvedPackage,
            file: VirtualFile,
        ) -> usize {
            let number = self.visited.len();
            self.visited.insert(file, number);
            let position = self.open.len();
            self.open.push(OpenModule {
                file,
                imports: Vec::new(),
                errors: Vec::new(),
            });

            let mut imports = Vec::new();
            let mut errors = Vec::new();
            let mut lowest = number;
            for written in parse_virtual_file(db, file).imports {
                match self.resolve(db, owner, &written) {
                    Ok(Some((dep_package, dep_file))) => {
                        imports.push((written, dep_file));
                        if self.prepared.contains_key(&dep_file) {
                            continue;
                        }
                        let reached = match self.visited.get(&dep_file) {
                            Some(&open) => open,
                            None => self.prepare(db, dep_package, dep_file),
                        };
                        lowest = lowest.min(reached);
                    }
                    Ok(None) => {}
                    Err(reason) => errors.push((written, reason)),
                }
            }

            self.open[position].imports = imports;
            self.open[position].errors = errors;

            if lowest == number {
                let mut group = Vec::new();
                for member in self.open.split_off(position) {
                    let mut resolved_imports = Vec::new();
                    let mut member_errors = member.errors;
                    for (written, dep_file) in member.imports {
                        if let Some(&dep_deps) = self.prepared.get(&dep_file) {
                            resolved_imports.push(VirtualImport {
                                written,
                                file: dep_file,
                                deps: Some(dep_deps),
                            });
                        } else {
                            let reason = format!("Cyclic import of module '{written}'.");
                            member_errors.push((written, reason));
                        }
                    }
                    let deps = update_virtual_deps(
                        db,
                        self.cache,
                        member.file,
                        resolved_imports,
                        member_errors,
                        self.include_dirs.clone(),
                    );
                    group.push((member.file, deps));
                }
                self.prepared.extend(group);
            }
            lowest
        }

        fn resolve(
            &mut self,
            db: &mut salsa::DatabaseImpl,
            owner: &ResolvedPackage,
            written: &str,
        ) -> Result<Option<(&'a ResolvedPackage, VirtualFile)>, String> {
            let Some(module) = self.workspace.resolve_import(owner, written)? else {
                return Ok(None);
            };
            let package = self
                .workspace
                .package_by_name(&module.package)
                .expect("resolved module belongs to the workspace");
            let file = (self.load)(db, module)?;
            Ok(Some((package, file)))
        }
    }

    let mut project = Project {
        workspace,
        cache,
        visited: HashMap::new(),
        open: Vec::new(),
        prepared: HashMap::new(),
        include_dirs: workspace.native_include_dirs(avocet_pkg::TargetOs::host()),
        load: &mut load,
    };
    project.prepare(db, owner, file);
    let root = project.prepared[&file];
    PreparedPackageDeps {
        root,
        modules: project.prepared.into_iter().collect(),
    }
}

/// Memoized parse result + raw imported module paths for a [`VirtualFile`].
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedVirtualFile {
    pub program: Arc<avocet_parser::Program>,
    pub diagnostics: Vec<Diagnostic>,
    pub imports: Vec<String>,
}

impl Eq for ParsedVirtualFile {}

/// Memoized parse + HIR analysis output shared between checking and symbol indexing.
#[derive(Clone, Debug, PartialEq)]
pub struct AnalyzedFile {
    pub parse_diagnostics: Vec<Diagnostic>,
    pub hir_diagnostics: Vec<Diagnostic>,
    pub hir_program: Arc<HirProgram>,
}

impl Eq for AnalyzedFile {}

/// Memoized output of running `parse -> hir -> mir` on a `VirtualFile`.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckedFile {
    pub diagnostics: Vec<Diagnostic>,
    pub mir_program: Option<MirProgram>,
}

impl Eq for CheckedFile {}

/// Incremental `salsa` query: parses a [`VirtualFile`] and records its imported module paths.
#[salsa::tracked]
pub fn parse_virtual_file(db: &dyn salsa::Database, file: VirtualFile) -> ParsedVirtualFile {
    let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
    let parsed = avocet_parser::parse(&source);
    let mut imports = Vec::new();
    for item in &parsed.program.items {
        if let Item::Use(u) = item
            && u.foreign.is_none()
        {
            let mod_path = u
                .path
                .segments
                .iter()
                .map(|id| id.name.as_str())
                .collect::<Vec<_>>()
                .join(".");
            imports.push(mod_path);
        }
    }
    ParsedVirtualFile {
        program: Arc::new(parsed.program),
        diagnostics: parsed.diagnostics,
        imports,
    }
}

/// Incremental `salsa` early-cutoff query: extracts a span-free [`ModuleExport`] for downstream
/// virtual buffers that `use` this module.
#[salsa::tracked]
pub fn export_virtual_file(db: &dyn salsa::Database, file: VirtualFile) -> Arc<ModuleExport> {
    let mut export = standalone_export(db, file);
    export.strip_spans();
    Arc::new(export)
}

fn standalone_export(db: &dyn salsa::Database, file: VirtualFile) -> ModuleExport {
    let parsed = parse_virtual_file(db, file);
    let path = file.path(db).clone();
    let mod_name = file.module(db).clone();
    let source = SourceFile::new(path, file.text(db).clone());
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    ModuleExport::from_hir(mod_name, &hir.program)
}

#[salsa::tracked]
fn export_package_module(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> Arc<ModuleExport> {
    let analyzed = analyze_virtual_file(db, file, deps);
    let mut export = ModuleExport::from_hir(file.module(db).clone(), &analyzed.hir_program);
    export.strip_spans();
    Arc::new(export)
}

/// Shared incremental `salsa` query: parses and lowers a [`VirtualFile`] to HIR against its
/// direct [`VirtualDeps`].
#[salsa::tracked]
pub fn analyze_virtual_file(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> AnalyzedFile {
    let parsed = parse_virtual_file(db, file);
    let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
    let include_dirs = deps.c_include_dirs(db);
    let lower = |mut registry: ModuleRegistry| {
        registry.c_include_dirs = include_dirs.clone();
        avocet_hir::lower_with_registry(&source, &parsed.program, &registry)
    };
    let hir = if let Some(registry) = import_registry(db, file, deps, false) {
        let hir = lower(registry);
        // `E4030` also points into the module that declares the called function. Only a file
        // that has this error depends on the locations in its imports.
        let locates = |d: &Diagnostic| d.code == avocet_diag::ErrorCode::E4030.as_str();
        if hir.diagnostics.iter().any(locates)
            && let Some(registry) = import_registry(db, file, deps, true)
        {
            lower(registry)
        } else {
            hir
        }
    } else {
        avocet_hir::lower_and_check_with_c_includes(&source, &parsed.program, include_dirs)
    };
    AnalyzedFile {
        parse_diagnostics: parsed.diagnostics,
        hir_diagnostics: hir.diagnostics,
        hir_program: Arc::new(hir.program),
    }
}

/// Keeps dependency spans for navigation while normal checking compares span-free exports.
#[salsa::tracked]
pub fn definition_sites(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> Arc<Vec<Definition>> {
    let parsed = parse_virtual_file(db, file);
    let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
    let registry = import_registry(db, file, deps, true);
    Arc::new(avocet_hir::resolve_definitions(
        &source,
        &parsed.program,
        registry.as_ref(),
    ))
}

fn export_for_import(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: Option<VirtualDeps>,
    keep_spans: bool,
) -> ModuleExport {
    let mut export = match (deps, keep_spans) {
        (Some(deps), true) => ModuleExport::from_hir(
            file.module(db).clone(),
            &analyze_virtual_file(db, file, deps).hir_program,
        ),
        (None, true) => standalone_export(db, file),
        (Some(deps), false) => (*export_package_module(db, file, deps)).clone(),
        (None, false) => (*export_virtual_file(db, file)).clone(),
    };
    if keep_spans {
        export.retain_definition_spans();
    }
    export
}

fn import_registry(
    db: &dyn salsa::Database,
    root: VirtualFile,
    deps: VirtualDeps,
    keep_spans: bool,
) -> Option<ModuleRegistry> {
    let imports = deps.imports(db);
    let errors = deps.errors(db);
    if imports.is_empty() && errors.is_empty() {
        return None;
    }

    let mut registry = ModuleRegistry::new();
    for (written, reason) in errors {
        registry.reject_import(written.clone(), reason.clone());
    }
    let mut visited = HashSet::from([root]);
    let mut transitive = Vec::new();
    for dep in imports {
        registry.bind_import(dep.written.clone(), dep.file.module(db).clone());
        if visited.insert(dep.file) {
            let export = export_for_import(db, dep.file, dep.deps, keep_spans);
            registry.register(export);
            if let Some(sub_deps) = dep.deps {
                transitive.push(sub_deps);
            }
        }
    }
    // Walk transitive imports so indirectly reached types keep their fields, methods, enums,
    // and invariants while Salsa still tracks each upstream export for early cutoff.
    while let Some(sub_deps) = transitive.pop() {
        for dep in sub_deps.imports(db) {
            if visited.insert(dep.file) {
                let export = export_for_import(db, dep.file, dep.deps, keep_spans);
                registry.register(export);
                if let Some(next_deps) = dep.deps {
                    transitive.push(next_deps);
                }
            }
        }
    }
    Some(registry)
}

#[salsa::tracked]
fn export_standalone_kernel_fns(
    db: &dyn salsa::Database,
    file: VirtualFile,
) -> Arc<avocet_mir::ImportedKernelFns> {
    let parsed = parse_virtual_file(db, file);
    if !parsed.diagnostics.is_empty() {
        return Arc::new(avocet_mir::ImportedKernelFns::new());
    }
    let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
    let hir = avocet_hir::lower_and_check(&source, &parsed.program);
    let mir = avocet_mir::lower_and_check(&source, &hir.program);
    let empty = avocet_mir::ImportedKernelFns::new();
    Arc::new(avocet_mir::export_kernel_fns(
        file.module(db),
        &mir.program,
        &empty,
    ))
}

#[salsa::tracked]
fn export_package_kernel_fns(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> Arc<avocet_mir::ImportedKernelFns> {
    let analyzed = analyze_virtual_file(db, file, deps);
    if !analyzed.parse_diagnostics.is_empty() {
        return Arc::new(avocet_mir::ImportedKernelFns::new());
    }
    let imported = collect_imported_kernel_fns(db, file, deps);
    let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
    let mir = avocet_mir::lower_and_check_with_kernels(&source, &analyzed.hir_program, &imported);
    Arc::new(avocet_mir::export_kernel_fns(
        file.module(db),
        &mir.program,
        &imported,
    ))
}

fn collect_imported_kernel_fns(
    db: &dyn salsa::Database,
    root: VirtualFile,
    deps: VirtualDeps,
) -> avocet_mir::ImportedKernelFns {
    let mut visited = HashSet::from([root]);
    let mut out = avocet_mir::ImportedKernelFns::new();
    for dep in deps.imports(db) {
        if !visited.insert(dep.file) {
            continue;
        }
        let exported = match dep.deps {
            Some(sub_deps) => export_package_kernel_fns(db, dep.file, sub_deps),
            None => export_standalone_kernel_fns(db, dep.file),
        };
        out.extend(exported.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    out
}

/// Incremental `salsa` query: re-runs full `parse -> hir -> mir` only when `file` or its
/// imported modules' exported API surfaces change.
#[salsa::tracked]
pub fn check_virtual_file(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> CheckedFile {
    let analyzed = analyze_virtual_file(db, file, deps);
    let mut diagnostics = analyzed.parse_diagnostics;
    let mut mir_program = None;

    if diagnostics.is_empty() {
        diagnostics.extend(analyzed.hir_diagnostics);

        let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
        // Like `avocet check FILE`, a check of one file takes it as the program's entry.
        diagnostics.extend(avocet_hir::entry_point_diagnostic(
            &source,
            &analyzed.hir_program,
        ));
        let imported_kernels = if avocet_mir::hir_uses_std_par(&analyzed.hir_program)
            && !deps.imports(db).is_empty()
        {
            collect_imported_kernel_fns(db, file, deps)
        } else {
            avocet_mir::ImportedKernelFns::new()
        };
        let mir = avocet_mir::lower_and_check_with_kernels(
            &source,
            &analyzed.hir_program,
            &imported_kernels,
        );
        diagnostics.extend(mir.diagnostics);

        if diagnostics.is_empty() {
            mir_program = Some(mir.program);
        }
    }

    CheckedFile {
        diagnostics,
        mir_program,
    }
}

/// Incremental Cranelift preparation for one module. Salsa records the module's MIR query as
/// the dependency (it holds the values of imported constants), so a module is not prepared
/// again when its own MIR is unchanged.
#[salsa::tracked]
fn prepare_native_module(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> Option<Arc<MirProgram>> {
    let raw = check_virtual_file(db, file, deps).mir_program?;
    Some(Arc::new(avocet_codegen_cranelift::prepare_native_mir(&raw)))
}

#[derive(Clone, Debug)]
struct NativeSelectionModule {
    module: String,
    mir: Arc<MirProgram>,
    exports: HashMap<String, avocet_codegen_cranelift::NativeExport>,
}

impl PartialEq for NativeSelectionModule {
    fn eq(&self, other: &Self) -> bool {
        self.module == other.module
            && self.exports == other.exports
            && native_selection_interface_eq(&self.mir, &other.mir)
    }
}

impl Eq for NativeSelectionModule {}

/// Compare only dependency data that can affect a downstream module's selection. Function and
/// method bodies are represented by `exports`; private body edits therefore cut off propagation.
fn native_selection_interface_eq(a: &MirProgram, b: &MirProgram) -> bool {
    a.structs == b.structs
        && a.enums == b.enums
        && a.imported_structs == b.imported_structs
        && a.imported_enums == b.imported_enums
        && a.functions.len() == b.functions.len()
        && a.functions.iter().zip(&b.functions).all(|(a, b)| {
            a.sig.name == b.sig.name
                && a.sig.is_pub == b.sig.is_pub
                && a.sig.is_default_thunk() == b.sig.is_default_thunk()
                && a.sig.generic_params == b.sig.generic_params
        })
        && a.impls.len() == b.impls.len()
        && a.impls.iter().zip(&b.impls).all(|(a, b)| {
            a.generic_params == b.generic_params
                && a.target_type == b.target_type
                && a.methods.len() == b.methods.len()
                && a.methods.iter().zip(&b.methods).all(|(a, b)| {
                    a.sig.name == b.sig.name
                        && a.sig.is_pub == b.sig.is_pub
                        && a.sig.generic_params == b.sig.generic_params
                        && a.sig.return_type == b.sig.return_type
                        && a.sig.params.len() == b.sig.params.len()
                        && a.sig.params.iter().zip(&b.sig.params).all(|(a, b)| {
                            a.name == b.name
                                && a.is_mut == b.is_mut
                                && a.is_self == b.is_self
                                && a.ty == b.ty
                                && a.has_default == b.has_default
                        })
                        && a.cfg.params.iter().map(|p| (&p.ty, p.ownership)).eq(b
                            .cfg
                            .params
                            .iter()
                            .map(|p| (&p.ty, p.ownership)))
                })
        })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct NativeSelectionSummary {
    /// Dependency-first transitive closure, including the module described by this summary.
    modules: Vec<NativeSelectionModule>,
}

/// Memoizes span-free native exports for a module and its dependency closure. Recursive calls
/// follow the acyclic import graph, so unchanged dependency summaries remain Salsa cutoffs.
#[salsa::tracked]
fn native_selection_summary(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> Option<Arc<NativeSelectionSummary>> {
    let mir = prepare_native_module(db, file, deps)?;
    let mut modules = Vec::new();
    let mut seen = HashSet::new();
    for import in deps.imports(db) {
        let import_deps = import.deps?;
        let summary = native_selection_summary(db, import.file, import_deps)?;
        for dependency in &summary.modules {
            if seen.insert(dependency.module.clone()) {
                modules.push(dependency.clone());
            }
        }
    }

    let dependency_exports = modules
        .iter()
        .flat_map(|module| {
            module
                .exports
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
        })
        .collect();
    let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
    let mut project: Vec<_> = modules
        .iter()
        .map(|module| (module.module.as_str(), &source, module.mir.as_ref()))
        .collect();
    // Diagnostics are intentionally discarded here: a cached export summary has no source spans.
    project.push((file.module(db).as_str(), &source, mir.as_ref()));
    let (exports, _) =
        avocet_codegen_cranelift::native_module_selection(&project, &dependency_exports);
    modules.push(NativeSelectionModule {
        module: file.module(db).clone(),
        mir,
        exports,
    });
    Some(Arc::new(NativeSelectionSummary { modules }))
}

fn full_native_diagnostics(
    db: &dyn salsa::Database,
    modules: &[(VirtualFile, VirtualDeps)],
    root: VirtualFile,
) -> Option<Vec<Diagnostic>> {
    let mut raw_project = Vec::with_capacity(modules.len());
    for &(file, deps) in modules {
        let program = check_virtual_file(db, file, deps).mir_program?;
        let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
        raw_project.push((file.module(db).clone(), source, program));
    }
    let project: Vec<_> = raw_project
        .iter()
        .map(|(name, source, mir)| (name.as_str(), source, mir))
        .collect();
    Some(
        avocet_codegen_cranelift::native_codegen_diagnostics(&project)
            .into_iter()
            .filter(|diagnostic| {
                diagnostic
                    .spans
                    .first()
                    .is_some_and(|span| &span.file == root.path(db))
            })
            .collect(),
    )
}

/// Check a dependency-first closure, reporting diagnostics for its final file only.
/// Keep native selection outside the per-file query since it needs imported bodies.
pub fn check_native_modules(
    db: &dyn salsa::Database,
    modules: &[(VirtualFile, VirtualDeps)],
) -> CheckedFile {
    let &(root, deps) = modules.last().expect("missing root module");
    let mut checked = check_virtual_file(db, root, deps);
    let Some(_) = &checked.mir_program else {
        return checked;
    };
    let mut dependency_summaries = Vec::new();
    let mut seen = HashSet::new();
    let mut summary_complete = true;
    for import in deps.imports(db) {
        let Some(import_deps) = import.deps else {
            summary_complete = false;
            break;
        };
        let Some(summary) = native_selection_summary(db, import.file, import_deps) else {
            summary_complete = false;
            break;
        };
        for module in &summary.modules {
            if seen.insert(module.module.clone()) {
                dependency_summaries.push(module.clone());
            }
        }
    }
    if !summary_complete
        || dependency_summaries.len() + 1 != modules.len()
        || dependency_summaries
            .iter()
            .zip(&modules[..modules.len() - 1])
            .any(|(summary, (file, _))| summary.module != *file.module(db))
    {
        if let Some(diagnostics) = full_native_diagnostics(db, modules, root) {
            checked.diagnostics.extend(diagnostics);
        }
        return checked;
    }
    let mirs: Option<Vec<_>> = modules
        .iter()
        .map(|(file, deps)| prepare_native_module(db, *file, *deps))
        .collect();
    let Some(mirs) = mirs else {
        if let Some(diagnostics) = full_native_diagnostics(db, modules, root) {
            checked.diagnostics.extend(diagnostics);
        }
        return checked;
    };
    let source_files: Vec<_> = modules
        .iter()
        .map(|(file, _)| SourceFile::new(file.path(db).clone(), file.text(db).clone()))
        .collect();
    let project: Vec<_> = modules
        .iter()
        .zip(&source_files)
        .zip(&mirs)
        .map(|(((file, _), source), mir)| (file.module(db).as_str(), source, mir.as_ref()))
        .collect();
    let dependency_exports = dependency_summaries
        .iter()
        .flat_map(|module| {
            module
                .exports
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
        })
        .collect();
    let (_, diagnostics) =
        avocet_codegen_cranelift::native_module_selection(&project, &dependency_exports);
    checked.diagnostics.extend(
        diagnostics
            .into_iter()
            .filter(|d| d.spans.first().is_some_and(|s| &s.file == root.path(db))),
    );
    checked
}

/// Incremental `salsa` query: extracts the memoized [`ModuleIndex`] (symbols, contracts,
/// invariants, call graph, and usage sites) for a single [`VirtualFile`].
#[salsa::tracked]
pub fn index_virtual_file(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> Arc<ModuleIndex> {
    let analyzed = analyze_virtual_file(db, file, deps);
    let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
    let parsed = parse_virtual_file(db, file);
    let mut index = build_module_index(&source, &analyzed.hir_program);
    index.documentation =
        avocet_hir::index_module_documentation(&index.module_name, &source, &parsed.program);
    Arc::new(index)
}
