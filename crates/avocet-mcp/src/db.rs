//! Incremental `salsa`-backed virtual buffer validation and symbol indexing pipeline.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use avocet_codegen_cranelift::{NativeDependencies, NativeExport, NativeInterface, TestRunReport};
use avocet_diag::{Diagnostic, ErrorCode, Severity, SourceFile};
use avocet_hir::{
    Definition, HirProgram, ImportError, ModuleExport, ModuleIndex, ModuleRegistry,
    build_module_index,
};
use avocet_mir::{
    CrossModuleGenerics, GenericInstance, ImportedKernelFns, ImportedModes, MAX_GENERIC_ROUNDS,
    MirProgram,
};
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
    pub errors: Vec<(String, ImportError)>,
    /// `[native] include-dirs` of the file's workspace, searched for `use c` headers (NAT-4).
    #[return_ref]
    pub c_include_dirs: Vec<std::path::PathBuf>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualImport {
    pub written: String,
    pub file: VirtualFile,
    pub deps: VirtualDeps,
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
    errors: Vec<(String, ImportError)>,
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
        errors: Vec<(String, ImportError)>,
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
                                deps: dep_deps,
                            });
                        } else {
                            let reason = format!("Cyclic import of module '{written}'.");
                            member_errors.push((written, reason.into()));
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
        ) -> Result<Option<(&'a ResolvedPackage, VirtualFile)>, ImportError> {
            if let Some(issue) = self.workspace.offline_issue_for_import(owner, written) {
                let code = match issue.cause {
                    avocet_pkg::OfflineDependencyCause::MissingLock => ErrorCode::E4033,
                    avocet_pkg::OfflineDependencyCause::StaleLock => ErrorCode::E4034,
                    avocet_pkg::OfflineDependencyCause::MissingSnapshot => ErrorCode::E4035,
                };
                return Err(ImportError {
                    code,
                    message: issue.message(),
                });
            }
            let Some(module) = self
                .workspace
                .resolve_import(owner, written)
                .map_err(ImportError::from)?
            else {
                return Ok(None);
            };
            let package = self
                .workspace
                .package_by_name(&module.package)
                .expect("resolved module belongs to the workspace");
            let file = (self.load)(db, module).map_err(ImportError::from)?;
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

/// The diagnostics of a check that starts at one [`VirtualFile`]: those of the file, and those
/// that its use of other modules' generic functions causes in these modules. A diagnostic that
/// a check of the other module reports by itself is not among them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CheckedFile {
    pub diagnostics: Vec<Diagnostic>,
}

impl Eq for CheckedFile {}

impl CheckedFile {
    pub fn has_errors(&self) -> bool {
        has_errors(&self.diagnostics)
    }
}

fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics.iter().any(|d| d.severity == Severity::Error)
}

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
fn export_module(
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
    let hir = if let Some(registry) = import_registry_cached(db, deps) {
        let hir = avocet_hir::lower_with_registry(&source, &parsed.program, &registry);
        // `E4030` also points into the module that declares the called function. Only a file
        // that has this error depends on the locations in its imports.
        let locates = |d: &Diagnostic| d.code == avocet_diag::ErrorCode::E4030.as_str();
        if hir.diagnostics.iter().any(locates)
            && let Some(mut registry) = import_registry(db, file, deps, true)
        {
            registry.c_include_dirs = include_dirs.clone();
            avocet_hir::lower_with_registry(&source, &parsed.program, &registry)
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
    deps: VirtualDeps,
    keep_spans: bool,
) -> Arc<ModuleExport> {
    if !keep_spans {
        return export_module(db, file, deps);
    }
    let analyzed = analyze_virtual_file(db, file, deps);
    let mut export = ModuleExport::from_hir(file.module(db).clone(), &analyzed.hir_program);
    export.retain_definition_spans();
    Arc::new(export)
}

/// Memoized span-free [`ModuleRegistry`] for `deps`, sharing upstream `Arc<ModuleExport>`
/// entries without deep-cloning them and staying cached across body edits of the importer.
#[salsa::tracked]
fn import_registry_cached(
    db: &dyn salsa::Database,
    deps: VirtualDeps,
) -> Option<Arc<ModuleRegistry>> {
    let imports = deps.imports(db);
    let errors = deps.errors(db);
    if imports.is_empty() && errors.is_empty() {
        return None;
    }

    let mut registry = ModuleRegistry::new();
    registry.c_include_dirs = deps.c_include_dirs(db).clone();
    for (written, reason) in errors {
        registry.reject_import(written.clone(), reason.clone());
    }
    let mut visited = HashSet::new();
    let mut transitive = Vec::new();
    for dep in imports {
        registry.bind_import(dep.written.clone(), dep.file.module(db).clone());
        if visited.insert(dep.file) {
            registry.register_shared(export_module(db, dep.file, dep.deps));
            transitive.push(dep.deps);
        }
    }
    // Walk transitive imports so indirectly reached types keep their fields, methods, enums,
    // and invariants while Salsa still tracks each upstream export for early cutoff.
    while let Some(sub_deps) = transitive.pop() {
        for dep in sub_deps.imports(db) {
            if visited.insert(dep.file) {
                registry.register_shared(export_module(db, dep.file, dep.deps));
                transitive.push(dep.deps);
            }
        }
    }
    Some(Arc::new(registry))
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
            registry.register_shared(export);
            transitive.push(dep.deps);
        }
    }
    // Walk transitive imports so indirectly reached types keep their fields, methods, enums,
    // and invariants while Salsa still tracks each upstream export for early cutoff.
    while let Some(sub_deps) = transitive.pop() {
        for dep in sub_deps.imports(db) {
            if visited.insert(dep.file) {
                let export = export_for_import(db, dep.file, dep.deps, keep_spans);
                registry.register_shared(export);
                transitive.push(dep.deps);
            }
        }
    }
    Some(registry)
}

/// The modules reached through `deps`, dependencies first, independent of the importing file's
/// own source text.
#[salsa::tracked]
fn dependency_closure(
    db: &dyn salsa::Database,
    deps: VirtualDeps,
) -> Arc<Vec<(VirtualFile, VirtualDeps)>> {
    fn visit(
        db: &dyn salsa::Database,
        file: VirtualFile,
        deps: VirtualDeps,
        seen: &mut HashSet<VirtualFile>,
        out: &mut Vec<(VirtualFile, VirtualDeps)>,
    ) {
        if seen.insert(file) {
            for dep in deps.imports(db) {
                visit(db, dep.file, dep.deps, seen, out);
            }
            out.push((file, deps));
        }
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for dep in deps.imports(db) {
        visit(db, dep.file, dep.deps, &mut seen, &mut out);
    }
    Arc::new(out)
}

/// A file and the files it reaches through `use`, dependencies first and `file` last.
#[salsa::tracked]
pub fn module_closure(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> Arc<Vec<(VirtualFile, VirtualDeps)>> {
    let mut out = (*dependency_closure(db, deps)).clone();
    if !out.iter().any(|&(dep, _)| dep == file) {
        out.push((file, deps));
    }
    Arc::new(out)
}

/// The instances of generic functions that the modules of one program request of each other.
///
/// A module is lowered with the instances of its own functions only (see [`own_instances`]).
/// Most modules have none, so they are lowered once whichever file a check starts from.
#[salsa::interned]
struct ProgramInstances<'db> {
    /// The file whose closure requests the instances. An instance can be for a type that its
    /// module does not import, whose definition only this closure has. `None` without instances.
    root: Option<(VirtualFile, VirtualDeps)>,
    #[return_ref]
    list: Vec<GenericInstance>,
    /// An instance still missing after [`MAX_GENERIC_ROUNDS`].
    #[return_ref]
    unresolved: Option<GenericInstance>,
}

fn no_instances(db: &dyn salsa::Database) -> ProgramInstances<'_> {
    ProgramInstances::new(db, None, Vec::new(), None)
}

/// The instances in `all` of functions of the modules that `keep` accepts.
fn filter_instances<'db>(
    db: &'db dyn salsa::Database,
    all: ProgramInstances<'db>,
    keep: impl Fn(&str) -> bool,
) -> ProgramInstances<'db> {
    let list: Vec<_> = all
        .list(db)
        .iter()
        .filter(|instance| keep(&instance.module))
        .cloned()
        .collect();
    if list.is_empty() {
        no_instances(db)
    } else {
        ProgramInstances::new(db, all.root(db), list, None)
    }
}

/// The instances in `all` that `file` or a module it reaches defines.
fn closure_instances<'db>(
    db: &'db dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
    all: ProgramInstances<'db>,
) -> ProgramInstances<'db> {
    if all.list(db).is_empty() {
        return no_instances(db);
    }
    let closure = module_closure(db, file, deps);
    filter_instances(db, all, |module| {
        closure.iter().any(|(file, _)| file.module(db) == module)
    })
}

/// The instances in `all` that lowering `file` reads: those of its own functions, and for a
/// module with `std.par` kernels, which are expanded with the functions they call, those of
/// every module it reaches.
fn own_instances<'db>(
    db: &'db dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
    all: ProgramInstances<'db>,
) -> ProgramInstances<'db> {
    if all.list(db).is_empty() {
        no_instances(db)
    } else if has_kernels(db, file, deps) {
        closure_instances(db, file, deps, all)
    } else {
        filter_instances(db, all, |module| file.module(db) == module)
    }
}

#[salsa::tracked]
fn has_kernels(db: &dyn salsa::Database, file: VirtualFile, deps: VirtualDeps) -> bool {
    avocet_mir::hir_uses_std_par(&analyze_virtual_file(db, file, deps).hir_program)
}

/// One module of a program, lowered to MIR as the CLI's project build lowers it.
#[derive(Debug, PartialEq)]
struct LoweredModule {
    /// The diagnostics of the MIR passes.
    diagnostics: Vec<Diagnostic>,
    program: MirProgram,
    /// The instances of other modules' generic functions that the module calls.
    requests: Vec<GenericInstance>,
}

impl Eq for LoweredModule {}

/// Combined parameter ownership modes of every dependency reached through `deps`, cached
/// independently of the importing file's body.
#[salsa::tracked]
fn dependency_param_modes(db: &dyn salsa::Database, deps: VirtualDeps) -> Arc<ImportedModes> {
    let dependencies = dependency_closure(db, deps);
    let mut modes = ImportedModes::new();
    for &(dep, dep_deps) in dependencies.iter() {
        modes.extend(
            param_modes(db, dep, dep_deps)
                .iter()
                .map(|(name, modes)| (name.clone(), modes.clone())),
        );
    }
    Arc::new(modes)
}

/// Whether any dependency reached through `deps` exports a generic function or method that
/// callers in another module may instantiate.
#[salsa::tracked]
fn dependency_has_generics(db: &dyn salsa::Database, deps: VirtualDeps) -> bool {
    dependency_closure(db, deps).iter().any(|&(dep, dep_deps)| {
        let export = export_module(db, dep, dep_deps);
        export.functions.values().any(|(is_pub, sig)| {
            (*is_pub || sig.is_synthesized()) && !sig.generic_params.is_empty()
        }) || export.methods_by_type.values().flatten().any(|m| {
            m.is_pub
                && m.function.is_none()
                && (!m.impl_generic_params.is_empty() || !m.sig.generic_params.is_empty())
        })
    })
}

/// Process-cached compiled artifacts for an embedded `std.*` module that contains Avocet
/// function bodies (RFC-0026 stage 2). Computed lazily on first reference so files that do not
/// call `std` Avocet bodies pay zero cost.
struct CompiledStdModule {
    name: String,
    source: SourceFile,
    mir: Arc<MirProgram>,
    param_modes: Arc<ImportedModes>,
    prepared: Arc<MirProgram>,
    native_interface: Arc<NativeInterface>,
    native_exports: Arc<NativeExports>,
}

fn compiled_std_modules_for_hirs(hirs: &[&HirProgram]) -> Vec<Arc<CompiledStdModule>> {
    let roots = avocet_hir::stdlib::used_std_body_modules_in_hir(hirs);
    if roots.is_empty() {
        return Vec::new();
    }
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<CompiledStdModule>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut visited = HashSet::new();
    let mut ordered = Vec::new();

    fn load_rec(
        name: &str,
        cache: &Mutex<HashMap<String, Arc<CompiledStdModule>>>,
        visited: &mut HashSet<String>,
        ordered: &mut Vec<Arc<CompiledStdModule>>,
    ) {
        if !visited.insert(name.to_string()) {
            return;
        }
        if let Some(existing) = cache.lock().unwrap().get(name).cloned() {
            ordered.push(existing);
            return;
        }
        let catalog = avocet_hir::stdlib::catalog();
        let Some(std_mod) = catalog.module(name) else {
            return;
        };
        let hir = avocet_hir::lower_std_module(name, &std_mod.source, &std_mod.program, None);
        let deps = avocet_hir::stdlib::used_std_body_modules_in_hir(&[&hir.program]);
        let mut dep_mods = Vec::new();
        for dep in deps {
            if dep != name {
                load_rec(&dep, cache, visited, &mut dep_mods);
            }
        }
        let mut modes = ImportedModes::new();
        for dep in &dep_mods {
            modes.extend(dep.param_modes.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        let generics = CrossModuleGenerics::for_module(name);
        let kernels = ImportedKernelFns::new();
        let (mir, _) = avocet_mir::lower_module_with_generics_and_kernels(
            &std_mod.source,
            &hir.program,
            &modes,
            &generics,
            &kernels,
        );
        let param_modes = Arc::new(avocet_mir::export_param_modes(name, &mir.program));
        let prepared = Arc::new(avocet_codegen_cranelift::prepare_native_mir(&mir.program));
        let native_interface = Arc::new(NativeInterface::new(&prepared));
        let dep_interfaces: Vec<(&str, &NativeInterface)> = dep_mods
            .iter()
            .map(|d| (d.name.as_str(), d.native_interface.as_ref()))
            .collect();
        let mut dep_exports = NativeExports::new();
        for dep in &dep_mods {
            dep_exports.extend(
                dep.native_exports
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
        }
        let (native_exports, _) = avocet_codegen_cranelift::native_module_selection(
            &dep_interfaces,
            &dep_exports,
            (name, &std_mod.source, &prepared),
        );
        let compiled = Arc::new(CompiledStdModule {
            name: name.to_string(),
            source: std_mod.source.clone(),
            mir: Arc::new(mir.program),
            param_modes,
            prepared,
            native_interface,
            native_exports: Arc::new(native_exports),
        });
        cache
            .lock()
            .unwrap()
            .insert(name.to_string(), Arc::clone(&compiled));
        ordered.extend(dep_mods);
        ordered.push(compiled);
    }

    for root in roots {
        load_rec(&root, cache, &mut visited, &mut ordered);
    }
    ordered
}

/// Lowers a module to MIR with `instances` of its generic functions, or returns `None` if it
/// does not parse.
///
/// The database keeps the MIR of a bounded number of modules, because a long session collects
/// one entry for each set of types that edits use a module's generic functions with.
#[salsa::tracked(lru = 4096)]
fn lower_module<'db>(
    db: &'db dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
    instances: ProgramInstances<'db>,
) -> Option<Arc<LoweredModule>> {
    let analyzed = analyze_virtual_file(db, file, deps);
    if !analyzed.parse_diagnostics.is_empty() {
        return None;
    }
    let dependencies = dependency_closure(db, deps);
    let std_mods = compiled_std_modules_for_hirs(&[&analyzed.hir_program]);
    let dep_modes = dependency_param_modes(db, deps);
    let merged_modes;
    let modes: &ImportedModes = if std_mods.is_empty() {
        &dep_modes
    } else {
        let mut combined = (*dep_modes).clone();
        for sm in &std_mods {
            combined.extend(sm.param_modes.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        merged_modes = combined;
        &merged_modes
    };
    let mut kernels = ImportedKernelFns::new();
    if !dependencies.is_empty() && has_kernels(db, file, deps) {
        kernels = dependency_kernels(db, &dependencies, instances);
    }

    let module = file.module(db);
    let generics = if let Some((root, root_deps)) = instances.root(db) {
        let exports: HashMap<String, Arc<ModuleExport>> = module_closure(db, root, root_deps)
            .iter()
            .map(|&(file, deps)| (file.module(db).clone(), export_module(db, file, deps)))
            .collect();
        let own = instances.list(db).iter().filter(|i| i.module == *module);
        CrossModuleGenerics::new(module, &exports, own.cloned().collect())
    } else if dependency_has_generics(db, deps) {
        let exports: HashMap<String, Arc<ModuleExport>> = dependencies
            .iter()
            .map(|&(dep, dep_deps)| (dep.module(db).clone(), export_module(db, dep, dep_deps)))
            .collect();
        let own_types: HashSet<String> = analyzed
            .hir_program
            .structs
            .iter()
            .map(|s| s.name.clone())
            .chain(analyzed.hir_program.enums.iter().map(|e| e.name.clone()))
            .collect();
        CrossModuleGenerics::new_with_own_types(module, own_types, &exports, Vec::new())
    } else {
        CrossModuleGenerics::for_module(module)
    };
    let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
    let (mir, requests) = avocet_mir::lower_module_with_generics_and_kernels(
        &source,
        &analyzed.hir_program,
        modes,
        &generics,
        &kernels,
    );
    Some(Arc::new(LoweredModule {
        diagnostics: mir.diagnostics,
        program: mir.program,
        requests,
    }))
}

/// The parameter ownership that callers of a module's functions and methods must follow. An
/// instance of a generic function always borrows, as a caller assumes of a name it does not
/// find here, so the result is the same for every set of instances.
#[salsa::tracked]
fn param_modes(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> Arc<ImportedModes> {
    let lowered = lower_module(db, file, deps, no_instances(db));
    Arc::new(lowered.map_or_else(ImportedModes::new, |lowered| {
        avocet_mir::export_param_modes(file.module(db), &lowered.program)
    }))
}

/// The bodies of a module's functions that `std.par` kernels of other modules can expand.
#[salsa::tracked]
fn export_kernels<'db>(
    db: &'db dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
    instances: ProgramInstances<'db>,
) -> Arc<ImportedKernelFns> {
    let own = own_instances(db, file, deps, instances);
    let Some(lowered) = lower_module(db, file, deps, own) else {
        return Arc::default();
    };
    let closure = module_closure(db, file, deps);
    let imported = dependency_kernels(db, &closure[..closure.len() - 1], instances);
    Arc::new(avocet_mir::export_kernel_fns(
        file.module(db),
        &lowered.program,
        &imported,
    ))
}

fn dependency_kernels<'db>(
    db: &'db dyn salsa::Database,
    dependencies: &[(VirtualFile, VirtualDeps)],
    instances: ProgramInstances<'db>,
) -> ImportedKernelFns {
    let mut out = ImportedKernelFns::new();
    for &(file, deps) in dependencies {
        let kernels = export_kernels(db, file, deps, closure_instances(db, file, deps, instances));
        out.extend(kernels.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    out
}

/// Early-cutoff query for the instances that a module requests of others.
#[salsa::tracked]
fn instance_requests<'db>(
    db: &'db dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
    instances: ProgramInstances<'db>,
) -> Arc<Vec<GenericInstance>> {
    Arc::new(
        lower_module(db, file, deps, instances)
            .map(|lowered| lowered.requests.clone())
            .unwrap_or_default(),
    )
}

/// The instances that the program starting at `file` needs: its modules are lowered until none
/// requests an instance that it was not lowered with, in the order the CLI finds them.
#[salsa::tracked]
fn program_instances<'db>(
    db: &'db dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> ProgramInstances<'db> {
    let closure = module_closure(db, file, deps);
    let mut list: Vec<GenericInstance> = Vec::new();
    for round in 1.. {
        let all = ProgramInstances::new(db, Some((file, deps)), list.clone(), None);
        let mut fresh: Vec<GenericInstance> = Vec::new();
        for &(module, module_deps) in closure.iter() {
            let own = own_instances(db, module, module_deps, all);
            for request in instance_requests(db, module, module_deps, own).iter() {
                if !list.contains(request) && !fresh.contains(request) {
                    fresh.push(request.clone());
                }
            }
        }
        if fresh.is_empty() {
            return all;
        }
        if round == MAX_GENERIC_ROUNDS {
            let unresolved = fresh.into_iter().next();
            return ProgramInstances::new(db, Some((file, deps)), list, unresolved);
        }
        list.extend(fresh);
    }
    unreachable!("the loop returns by its last round")
}

/// Whether a module has no errors of its own when lowered with `instances`.
#[salsa::tracked]
fn module_compiles<'db>(
    db: &'db dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
    instances: ProgramInstances<'db>,
) -> bool {
    let analyzed = analyze_virtual_file(db, file, deps);
    !has_errors(&analyzed.hir_diagnostics)
        && lower_module(db, file, deps, instances)
            .is_some_and(|lowered| !has_errors(&lowered.diagnostics))
}

/// Checks a file as [`check_virtual_file`] does, without the native selection.
#[salsa::tracked]
pub fn check_front_end(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> CheckedFile {
    let analyzed = analyze_virtual_file(db, file, deps);
    let mut diagnostics = analyzed.parse_diagnostics;
    if !diagnostics.is_empty() {
        return CheckedFile { diagnostics };
    }
    let all = program_instances(db, file, deps);
    diagnostics.extend(analyzed.hir_diagnostics);
    let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
    // Like `avocet check FILE`, a check of one file takes it as the program's entry.
    diagnostics.extend(avocet_hir::entry_point_diagnostic(
        &source,
        &analyzed.hir_program,
    ));
    let own = own_instances(db, file, deps, all);
    let lowered = lower_module(db, file, deps, own).expect("the file parses");
    diagnostics.extend(lowered.diagnostics.iter().cloned());

    // Only a module that defines instances is lowered otherwise than by its own check.
    let mut elsewhere = Vec::new();
    let closure = module_closure(db, file, deps);
    for &(dep, dep_deps) in &closure[..closure.len() - 1] {
        if all.list(db).iter().any(|i| i.module == *dep.module(db))
            && let Some(lowered) =
                lower_module(db, dep, dep_deps, own_instances(db, dep, dep_deps, all))
        {
            elsewhere.extend(lowered.diagnostics.iter().cloned());
        }
    }
    retain_unreported(db, &closure, &mut elsewhere, check_front_end);
    diagnostics.extend(elsewhere);
    if let Some(instance) = all.unresolved(db) {
        diagnostics.push(too_many_rounds(instance));
    }
    CheckedFile { diagnostics }
}

/// Removes the diagnostics that a `check` of a dependency in `closure` reports by itself.
fn retain_unreported(
    db: &dyn salsa::Database,
    closure: &[(VirtualFile, VirtualDeps)],
    diagnostics: &mut Vec<Diagnostic>,
    check: impl Fn(&dyn salsa::Database, VirtualFile, VirtualDeps) -> CheckedFile,
) {
    for &(dep, dep_deps) in &closure[..closure.len() - 1] {
        if diagnostics.is_empty() {
            return;
        }
        let reported = check(db, dep, dep_deps).diagnostics;
        diagnostics.retain(|d| !reported.contains(d));
    }
}

fn too_many_rounds(instance: &GenericInstance) -> Diagnostic {
    Diagnostic::builder(
        ErrorCode::E4031,
        format!(
            "Generic functions instantiate each other across modules more than \
             {MAX_GENERIC_ROUNDS} levels deep; last request: {}.{}.",
            instance.module, instance.template
        ),
    )
    .build()
}

/// The MIR of a module after the Cranelift preparation passes.
#[salsa::tracked(lru = 4096)]
fn prepare_native_module<'db>(
    db: &'db dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
    instances: ProgramInstances<'db>,
) -> Option<Arc<MirProgram>> {
    let lowered = lower_module(db, file, deps, instances)?;
    Some(Arc::new(avocet_codegen_cranelift::prepare_native_mir(
        &lowered.program,
    )))
}

/// Early-cutoff query for what the native selection of an importer reads from a module besides
/// its exports. It is asked only of modules that compile.
#[salsa::tracked]
fn native_interface(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> Arc<NativeInterface> {
    let prepared = prepare_native_module(db, file, deps, no_instances(db));
    Arc::new(NativeInterface::new(&prepared.unwrap_or_default()))
}

type NativeExports = HashMap<String, NativeExport>;

#[derive(Debug, Default, PartialEq)]
struct SelectedModule {
    exports: NativeExports,
    diagnostics: Vec<Diagnostic>,
}

impl Eq for SelectedModule {}

/// Pre-indexed native selection data for the dependencies reached through `deps`, cached
/// independently of the importing file's own source text.
#[salsa::tracked]
fn dependency_native_context(
    db: &dyn salsa::Database,
    deps: VirtualDeps,
) -> Arc<NativeDependencies> {
    let dependencies = dependency_closure(db, deps);
    let mut exports = NativeExports::new();
    let mut interfaces = Vec::with_capacity(dependencies.len());
    for &(dep, dep_deps) in dependencies.iter() {
        interfaces.push((dep.module(db).as_str(), native_interface(db, dep, dep_deps)));
        let native = native_exports(db, dep, dep_deps);
        exports.extend(native.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    let interfaces: Vec<_> = interfaces
        .iter()
        .map(|(module, interface)| (*module, interface.as_ref()))
        .collect();
    Arc::new(NativeDependencies::new(&interfaces, exports))
}

/// The native exports and the unsupported bodies of a module of a program without generic
/// bodies, from the interfaces and exports of the modules it reaches.
#[salsa::tracked]
fn select_native_module(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> Arc<SelectedModule> {
    let Some(mir) = prepare_native_module(db, file, deps, no_instances(db)) else {
        return Arc::default();
    };
    let analyzed = analyze_virtual_file(db, file, deps);
    let std_mods = compiled_std_modules_for_hirs(&[&analyzed.hir_program]);
    let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
    let (exports, diagnostics) = if std_mods.is_empty() {
        let native_deps = dependency_native_context(db, deps);
        avocet_codegen_cranelift::native_module_selection_with_deps(
            &native_deps,
            (file.module(db), &source, &mir),
        )
    } else {
        let dependencies = dependency_closure(db, deps);
        let mut dep_exports = NativeExports::new();
        let mut dep_ifaces: Vec<(String, Arc<NativeInterface>)> =
            Vec::with_capacity(std_mods.len() + dependencies.len());
        for sm in &std_mods {
            dep_ifaces.push((sm.name.clone(), Arc::clone(&sm.native_interface)));
            dep_exports.extend(
                sm.native_exports
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
        }
        for &(dep, dep_deps) in dependencies.iter() {
            dep_ifaces.push((dep.module(db).clone(), native_interface(db, dep, dep_deps)));
            let native = native_exports(db, dep, dep_deps);
            dep_exports.extend(native.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        let iface_refs: Vec<(&str, &NativeInterface)> = dep_ifaces
            .iter()
            .map(|(m, i)| (m.as_str(), i.as_ref()))
            .collect();
        avocet_codegen_cranelift::native_module_selection(
            &iface_refs,
            &dep_exports,
            (file.module(db), &source, &mir),
        )
    };
    Arc::new(SelectedModule {
        exports,
        diagnostics,
    })
}

/// Early-cutoff query for a module's native exports, which hold no source positions.
#[salsa::tracked]
fn native_exports(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> Arc<NativeExports> {
    Arc::new(select_native_module(db, file, deps).exports.clone())
}

/// Checks a file and the modules it reaches as `avocet check` does, and returns the diagnostics
/// described at [`CheckedFile`].
#[salsa::tracked]
pub fn check_virtual_file(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
) -> CheckedFile {
    let mut checked = check_front_end(db, file, deps);
    if checked.has_errors() {
        return checked;
    }
    let all = program_instances(db, file, deps);
    let closure = module_closure(db, file, deps);
    if !closure
        .iter()
        .all(|&(file, deps)| module_compiles(db, file, deps, own_instances(db, file, deps, all)))
    {
        return checked;
    }
    if !closure
        .iter()
        .any(|&(file, deps)| native_interface(db, file, deps).has_generic_bodies())
    {
        let selection = select_native_module(db, file, deps);
        checked
            .diagnostics
            .extend(selection.diagnostics.iter().cloned());
        return checked;
    }

    // Generic bodies can call the functions of modules that use them, so no order of the
    // modules puts every callee first: select the whole program.
    let analyzed_closure: Vec<_> = closure
        .iter()
        .map(|&(file, deps)| analyze_virtual_file(db, file, deps))
        .collect();
    let hir_refs: Vec<&HirProgram> = analyzed_closure
        .iter()
        .map(|a| a.hir_program.as_ref())
        .collect();
    let std_mods = compiled_std_modules_for_hirs(&hir_refs);
    let mut modules: Vec<(String, SourceFile, Arc<MirProgram>)> = std_mods
        .iter()
        .map(|sm| (sm.name.clone(), sm.source.clone(), Arc::clone(&sm.prepared)))
        .collect();
    for &(file, deps) in closure.iter() {
        let mir = prepare_native_module(db, file, deps, own_instances(db, file, deps, all));
        let source = SourceFile::new(file.path(db).clone(), file.text(db).clone());
        modules.push((
            file.module(db).clone(),
            source,
            mir.expect("the module compiles"),
        ));
    }
    let module_refs: Vec<_> = modules
        .iter()
        .map(|(module, source, mir)| (module.as_str(), source, mir.as_ref()))
        .collect();
    let mut selected = avocet_codegen_cranelift::native_prepared_diagnostics(&module_refs);
    let user_selected = selected.split_off(std_mods.len());
    let mut selected = user_selected;
    checked
        .diagnostics
        .extend(selected.pop().unwrap_or_default());
    let mut elsewhere = selected.into_iter().flatten().collect();
    retain_unreported(db, &closure, &mut elsewhere, check_virtual_file);
    checked.diagnostics.extend(elsewhere);
    checked
}

/// Runs the tests of `file`, and not those of the modules it reaches, in the program that
/// [`check_front_end`] checked.
pub fn run_file_tests(
    db: &dyn salsa::Database,
    file: VirtualFile,
    deps: VirtualDeps,
    filter: Option<&str>,
) -> Result<TestRunReport, String> {
    let all = program_instances(db, file, deps);
    let closure = module_closure(db, file, deps);
    let analyzed_closure: Vec<_> = closure
        .iter()
        .map(|&(m, d)| analyze_virtual_file(db, m, d))
        .collect();
    let hir_refs: Vec<&HirProgram> = analyzed_closure
        .iter()
        .map(|a| a.hir_program.as_ref())
        .collect();
    let std_mods = compiled_std_modules_for_hirs(&hir_refs);
    let mut modules = Vec::with_capacity(std_mods.len() + closure.len());
    for sm in &std_mods {
        let mut mir = (*sm.mir).clone();
        mir.tests.clear();
        modules.push((sm.name.clone(), sm.source.clone(), mir));
    }
    for &(module, module_deps) in closure.iter() {
        let own = own_instances(db, module, module_deps, all);
        let lowered = lower_module(db, module, module_deps, own)
            .filter(|_| module_compiles(db, module, module_deps, own))
            .ok_or_else(|| {
                let (path, root) = (module.path(db), file.path(db));
                format!("module '{path}' imported by '{root}' does not compile")
            })?;
        let mut mir = lowered.program.clone();
        if module != file {
            mir.tests.clear();
        }
        let source = SourceFile::new(module.path(db).clone(), module.text(db).clone());
        modules.push((module.module(db).clone(), source, mir));
    }
    for (index, (_, _, mir)) in modules.iter_mut().enumerate() {
        avocet_mir::call_site::assign_module_number(mir, index + 1);
    }
    let refs: Vec<_> = modules
        .iter()
        .map(|(name, _, mir)| (name.as_str(), mir))
        .collect();
    avocet_mir::call_site::verify_project(&refs)?;
    let modules: Vec<_> = modules
        .iter()
        .map(|(name, source, mir)| (name.clone(), source, mir))
        .collect();
    avocet_codegen_cranelift::run_project_tests(&modules, filter)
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

#[cfg(test)]
mod tests;
