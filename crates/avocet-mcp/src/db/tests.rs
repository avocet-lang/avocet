//! Differential tests of the incremental native check (RFC-0015): a long-lived database that
//! sees a sequence of edits must report what a new database reports, and what the CLI's project
//! build calculates from nothing.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use avocet_mir::ParamOwnership;
use salsa::Storage;

use super::*;

/// A database that logs the queries it executes, as `query(Id(n))`.
#[salsa::db]
#[derive(Clone, Default)]
struct LogDb {
    storage: Storage<Self>,
    executed: Arc<Mutex<Vec<String>>>,
}

#[salsa::db]
impl salsa::Database for LogDb {
    fn salsa_event(&self, event: &dyn Fn() -> salsa::Event) {
        if let salsa::EventKind::WillExecute { database_key } = event().kind {
            let mut log = self.executed.lock().unwrap_or_else(PoisonError::into_inner);
            log.push(format!("{database_key:?}"));
        }
    }
}

/// Module sources by module name. A `use` of a name that is not here stays unresolved.
type Sources = BTreeMap<String, String>;

fn sources(modules: &[(&str, &str)]) -> Sources {
    modules
        .iter()
        .map(|(name, text)| ((*name).to_string(), (*text).to_string()))
        .collect()
}

#[derive(Default)]
struct Project {
    db: LogDb,
    files: HashMap<String, (VirtualFile, VirtualDeps)>,
}

impl Project {
    fn new(sources: &Sources) -> Self {
        let mut project = Self::default();
        project.edit(sources);
        project
    }

    /// Changes the inputs that differ from `sources`, as the servers do.
    fn edit(&mut self, sources: &Sources) {
        for (name, text) in sources {
            if let Some((file, _)) = self.files.get(name) {
                if file.text(&self.db) != text {
                    let file = *file;
                    file.set_text(&mut self.db).to(text.clone());
                }
            } else {
                let path = format!("{name}.avo");
                let file = VirtualFile::new(&self.db, path, text.clone(), name.clone());
                let deps = VirtualDeps::new(&self.db, Vec::new(), Vec::new(), Vec::new());
                self.files.insert(name.clone(), (file, deps));
            }
        }
        self.files.retain(|name, _| sources.contains_key(name));
        for name in sources.keys() {
            let (file, deps) = self.files[name];
            let imports: Vec<_> = parse_virtual_file(&self.db, file)
                .imports
                .into_iter()
                .filter_map(|written| {
                    let &(file, deps) = self.files.get(&written)?;
                    Some(VirtualImport {
                        written,
                        file,
                        deps,
                    })
                })
                .collect();
            if *deps.imports(&self.db) != imports {
                deps.set_imports(&mut self.db).to(imports);
            }
        }
    }

    fn check(&self, name: &str) -> Vec<Diagnostic> {
        let (file, deps) = self.files[name];
        check_virtual_file(&self.db, file, deps).diagnostics
    }

    fn closure(&self, name: &str) -> Vec<String> {
        let (file, deps) = self.files[name];
        module_closure(&self.db, file, deps)
            .iter()
            .map(|(file, _)| file.module(&self.db).clone())
            .collect()
    }

    /// What the checks of `name` and of every module it reaches report together.
    fn check_closure(&self, name: &str) -> Vec<Diagnostic> {
        let closure = self.closure(name);
        closure.iter().flat_map(|name| self.check(name)).collect()
    }

    /// Runs `f` and returns how often each query executed for each module.
    fn executed(&mut self, f: impl FnOnce(&mut Self)) -> Executed {
        self.executed_log().clear();
        f(self);
        let log = std::mem::take(&mut *self.executed_log());
        Executed(log)
    }

    fn executed_log(&self) -> std::sync::MutexGuard<'_, Vec<String>> {
        let log = &self.db.executed;
        log.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct Executed(Vec<String>);

impl Executed {
    fn count(&self, query: &str) -> usize {
        let prefix = format!("{query}(");
        self.0.iter().filter(|q| q.starts_with(&prefix)).count()
    }
}

/// The result of the CLI's project build, calculated without a database.
struct FullCheck {
    /// Modules that do not parse stop the build before type checking.
    parses: bool,
    front_end: Vec<Diagnostic>,
    /// `None` when errors stop the build before the native selection.
    native: Option<avocet_codegen_cranelift::NativeSelection>,
}

fn full_check(sources: &Sources, order: &[String]) -> FullCheck {
    let files: Vec<_> = order
        .iter()
        .map(|name| SourceFile::new(format!("{name}.avo"), sources[name].clone()))
        .collect();
    let parsed: Vec<_> = files.iter().map(avocet_parser::parse).collect();
    let mut front_end: Vec<_> = parsed.iter().flat_map(|p| p.diagnostics.clone()).collect();
    if !front_end.is_empty() {
        return FullCheck {
            parses: false,
            front_end,
            native: None,
        };
    }

    let mut exports: HashMap<String, ModuleExport> = HashMap::new();
    let mut hirs = Vec::new();
    for ((name, source), parsed) in order.iter().zip(&files).zip(&parsed) {
        let mut registry = ModuleRegistry::new();
        let mut resolved = false;
        for item in &parsed.program.items {
            let Item::Use(decl) = item else { continue };
            let segments: Vec<_> = decl.path.segments.iter().map(|s| &*s.name).collect();
            let written = segments.join(".");
            if exports.contains_key(&written) {
                registry.bind_import(written.clone(), written);
                resolved = true;
            }
        }
        for export in exports.values() {
            registry.register(export.clone());
        }
        // A file that finds none of its imports is checked as a single file, which words
        // `E4002` differently.
        let hir = if resolved {
            avocet_hir::lower_with_registry(source, &parsed.program, &registry)
        } else {
            avocet_hir::lower_and_check(source, &parsed.program)
        };
        front_end.extend(hir.diagnostics);
        exports.insert(
            name.clone(),
            ModuleExport::from_hir(name.clone(), &hir.program),
        );
        hirs.push(hir.program);
    }
    let last = files.len() - 1;
    front_end.extend(avocet_hir::entry_point_diagnostic(
        &files[last],
        &hirs[last],
    ));

    let mut instances: Vec<GenericInstance> = Vec::new();
    let programs = loop {
        let mut diagnostics = Vec::new();
        let mut programs = Vec::new();
        let mut requests: Vec<GenericInstance> = Vec::new();
        let mut modes = ImportedModes::new();
        let mut kernels = ImportedKernelFns::new();
        for ((name, source), hir) in order.iter().zip(&files).zip(&hirs) {
            let own = instances.iter().filter(|i| i.module == *name).cloned();
            let generics = CrossModuleGenerics::new(name, &exports, own.collect());
            let (mir, needed) = avocet_mir::lower_module_with_generics_and_kernels(
                source, hir, &modes, &generics, &kernels,
            );
            let exported = avocet_mir::export_kernel_fns(name, &mir.program, &kernels);
            kernels.extend(exported);
            modes.extend(avocet_mir::export_param_modes(name, &mir.program));
            requests.extend(needed);
            diagnostics.extend(mir.diagnostics);
            programs.push(mir.program);
        }
        let known = instances.len();
        for request in requests {
            if !instances.contains(&request) {
                instances.push(request);
            }
        }
        if instances.len() == known {
            front_end.extend(diagnostics);
            break programs;
        }
    };
    let native = (!has_errors(&front_end)).then(|| {
        let modules: Vec<_> = order
            .iter()
            .zip(&files)
            .zip(&programs)
            .map(|((name, source), mir)| (name.as_str(), source, mir))
            .collect();
        avocet_codegen_cranelift::native_codegen_selection(&modules)
    });
    FullCheck {
        parses: true,
        front_end,
        native,
    }
}

/// Diagnostics with their spans and patches, in an order that does not depend on the check.
fn sorted(diagnostics: &[Diagnostic]) -> Vec<String> {
    let mut out: Vec<_> = diagnostics.iter().map(|d| format!("{d:#?}")).collect();
    out.sort();
    out
}

fn codes(diagnostics: &[Diagnostic]) -> Vec<(&str, &str)> {
    diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.spans.first().map_or("", |s| &*s.file)))
        .collect()
}

/// What a comparison covered, so that a test can require every kind of result.
#[derive(Debug, Default)]
struct Coverage {
    parse_errors: usize,
    front_end_errors: usize,
    unsupported: usize,
    modular: usize,
    whole_program: usize,
}

/// Compares every module of `project`, which reached `sources` through edits, with a new
/// database and with the full calculation.
fn assert_same_as_full(project: &Project, sources: &Sources, coverage: &mut Coverage) {
    let fresh = Project::new(sources);
    for name in sources.keys() {
        let context = || format!("module '{name}' of {sources:#?}");
        assert_eq!(project.check(name), fresh.check(name), "{}", context());

        let closure = project.closure(name);
        let full = full_check(sources, &closure);
        let reported = project.check_closure(name);
        if !full.parses {
            // The CLI stops here. The servers go on with the modules that do parse.
            let reported = sorted(&reported);
            for diagnostic in sorted(&full.front_end) {
                assert!(
                    reported.contains(&diagnostic),
                    "{diagnostic}\n{}",
                    context()
                );
            }
            coverage.parse_errors += 1;
            continue;
        }
        let mut expected = full.front_end;
        let Some(selection) = full.native else {
            // The CLI selects nothing in a program with errors. The servers still select the
            // modules that such an error does not reach.
            let reported = sorted(&reported);
            let expected = sorted(&expected);
            for diagnostic in &expected {
                assert!(reported.contains(diagnostic), "{diagnostic}\n{}", context());
            }
            for diagnostic in reported.iter().filter(|d| !expected.contains(d)) {
                assert!(
                    diagnostic.contains("code: \"E4017\""),
                    "{diagnostic}\n{}",
                    context()
                );
            }
            coverage.front_end_errors += 1;
            continue;
        };
        coverage.unsupported += usize::from(!selection.diagnostics.is_empty());
        expected.extend(selection.diagnostics);
        assert_eq!(sorted(&reported), sorted(&expected), "{}", context());

        let modules = || closure.iter().map(|name| project.files[name]);
        let db = &project.db;
        if modules().any(|(file, deps)| native_interface(db, file, deps).has_generic_bodies()) {
            coverage.whole_program += 1;
            continue;
        }
        let exports: NativeExports = modules()
            .flat_map(|(file, deps)| (*native_exports(db, file, deps)).clone())
            .collect();
        assert_eq!(exports, selection.exports, "{}", context());
        coverage.modular += 1;
    }
}

const UNSUPPORTED: &str = "    let rows: {i64: fn({u8: i64}) -> ()} = {:}\n    println(rows.len)\n";

const REC: &str = "pub struct Rec {\n    pub xs: [i64]\n    pub n: i64\n}\n\
    impl Rec {\n    pub fn more(self) -> Rec {\n        let mut ys = self.xs\n        ys.push(self.n)\n        return Rec { xs: ys, n: self.n }\n    }\n}\n";

/// The versions of each module that the random edits choose from. Modules import only modules
/// above them, so every combination is a valid import graph.
fn versions() -> Vec<(&'static str, Vec<String>)> {
    let size = "pub fn size(r: Rec) -> i64 { return r.xs.len + r.n }\n";
    let base = |rest: &str| format!("{REC}{rest}");
    let gen_first = "pub fn first<T>(v: T, n: i64) -> T { return v }\n";
    let shape = "pub trait Shape {\n    fn area(self) -> i64\n}\npub fn twice<T: Shape>(t: T) -> i64 { return t.area() * 2 }\n";
    vec![
        (
            "base",
            vec![
                base(size),
                format!("\n// moved\n\n{}", base(size)),
                base("fn part(r: Rec) -> i64 { return r.xs.len }\npub fn size(r: Rec) -> i64 { return part(r) * 2 }\n"),
                base(&format!("pub fn size(r: Rec) -> i64 {{\n{UNSUPPORTED}    return r.n\n}}\n")),
                base(&format!("{size}fn other() {{\n{UNSUPPORTED}}}\n")),
                // The export is gone, private, or has another signature.
                base(""),
                base("fn size(r: Rec) -> i64 { return r.n }\n"),
                base("pub fn size(r: Rec, k: i64) -> i64 { return r.n + k }\n"),
                base("pub fn size(r: Rec) -> str { return \"x\" }\n"),
                // A changed record, method and constant.
                base(size).replace("pub n: i64", "pub n: i64\n    pub tag: str = \"t\""),
                base(size).replace("pub fn more", "pub fn less"),
                base(size).replace("        ys.push(self.n)\n", UNSUPPORTED),
                base("pub fn size(r: Rec) -> i64 { return \"no\" }\n"),
                base("pub fn size(r: Rec) -> i64 { return let }\n"),
                base(&format!("@deprecated(note: \"use n\")\n{size}")),
            ],
        ),
        (
            "gen",
            vec![
                format!("{gen_first}{shape}"),
                format!("// moved\n{shape}{gen_first}"),
                format!("pub fn first<T>(v: T, n: i64) -> T {{\n    let mut xs = [v]\n    xs.push(v)\n    return xs[n]\n}}\n{shape}"),
                format!("pub fn first<T>(v: T, n: i64) -> T {{\n{UNSUPPORTED}    return v\n}}\n{shape}"),
                format!("pub fn first<T>(v: T, n: i64) -> T {{\n    println(v == v)\n    return v\n}}\n{shape}"),
                format!("pub fn first<T>(v: T, n: i64) -> T {{\n    if n > 0 {{ return first(v, n - 1) }}\n    return v\n}}\n{}", shape.replace("* 2", "* 3")),
                shape.to_string(),
                format!("pub fn first(v: i64, n: i64) -> i64 {{ return v + n }}\n{shape}"),
            ],
        ),
        (
            "left",
            vec![
                "use base\npub fn l(r: base.Rec) -> i64 { return base.size(r) + 1 }\n".to_string(),
                "use base\n\npub fn l(r: base.Rec) -> i64 { return base.size(r.more()) }\n".to_string(),
                "use base\nuse gen\npub fn l(r: base.Rec) -> i64 { return base.size(gen.first(r, 2)) }\n".to_string(),
                format!("use base\npub fn l(r: base.Rec) -> i64 {{\n{UNSUPPORTED}    return r.n\n}}\n"),
                "pub fn l(n: i64) -> i64 { return n }\n".to_string(),
                "use base\npub fn l(r: base.Rec) -> i64 { return r.missing }\n".to_string(),
            ],
        ),
        (
            "right",
            vec![
                "use base\npub fn size(r: base.Rec) -> base.Rec { return r.more() }\n".to_string(),
                "use base\npub fn size(r: base.Rec) -> base.Rec {\n    let mut c = r\n    c.n = base.size(r)\n    return c\n}\n".to_string(),
                "use gen\nuse base\npub fn wrap<T>(v: T) -> T { return gen.first(v, 1) }\npub fn size(r: base.Rec) -> base.Rec { return wrap(r) }\n".to_string(),
                "use base\nimpl base.Rec {\n}\npub fn size(r: base.Rec) -> base.Rec { return r }\n".to_string(),
            ],
        ),
        (
            "app",
            vec![
                "use left\nuse right\nuse base\npub fn main() {\n    let r = base.Rec { xs: [1], n: 2 }\n    println(left.l(right.size(r)))\n}\n".to_string(),
                "use right\nuse left\nuse base\n\npub fn main() {\n    let r = base.Rec { xs: [1], n: 2 }\n    println(left.l(r))\n    println(right.size(r).n)\n}\ntest \"t\" {\n    assert left.l(base.Rec { xs: [], n: 0 }) >= 0\n}\n".to_string(),
                "use gen\nuse base\nstruct Sq { n: i64 }\nimpl gen.Shape for Sq {\n    fn area(self) -> i64 { return self.n * self.n }\n}\npub fn main() {\n    println(gen.twice(Sq { n: 3 }))\n    println(gen.first(base.Rec { xs: [1], n: 2 }, 0).n)\n}\n".to_string(),
                format!("use gen\nuse base\nstruct Sq {{ r: base.Rec }}\nimpl gen.Shape for Sq {{\n    fn area(self) -> i64 {{\n{UNSUPPORTED}        return self.r.n\n    }}\n}}\npub fn main() {{\n    println(gen.twice(Sq {{ r: base.Rec {{ xs: [1], n: 2 }} }}))\n}}\n"),
                "use gen\npub fn main() {\n    let f = |x: i64| x + 1\n    let g = gen.first(f, 0)\n    println(g(1))\n}\n".to_string(),
                "use right\nuse base\npub fn main() {\n    println(right.wrap(base.Rec { xs: [], n: 1 }).n)\n    println(right.wrap(\"s\"))\n}\n".to_string(),
                "use left\nuse absent\npub fn main(n: i64) {\n    println(n)\n}\n".to_string(),
            ],
        ),
    ]
}

/// xorshift64*: the same edits on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let value = self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33;
        usize::try_from(value).unwrap() % n
    }
}

/// Edits, adds and removes modules at random and compares every state.
fn random_edits(seed: u64) {
    let versions = versions();
    let mut random = Random(seed);
    let mut state: Sources = versions
        .iter()
        .map(|(name, texts)| ((*name).to_string(), texts[0].clone()))
        .collect();
    let mut project = Project::new(&state);
    let mut coverage = Coverage::default();
    assert_same_as_full(&project, &state, &mut coverage);
    for _ in 0..150 {
        let (name, texts) = &versions[random.below(versions.len())];
        if random.below(12) == 0 && state.len() > 1 {
            state.remove(*name);
        } else {
            // The first version works with every other module's first version. Choosing it often
            // keeps most states free of errors, so that they reach the native selection.
            let version = random.below(texts.len() * 2).saturating_sub(texts.len());
            state.insert((*name).to_string(), texts[version].clone());
        }
        project.edit(&state);
        assert_same_as_full(&project, &state, &mut coverage);
    }
    println!("{coverage:?}");
    for count in [
        coverage.front_end_errors,
        coverage.unsupported,
        coverage.modular,
        coverage.whole_program,
    ] {
        assert!(count >= 10, "{coverage:?}");
    }
}

#[test]
fn random_edits_agree_with_the_full_calculation_1() {
    random_edits(0x9E37_79B9_7F4A_7C15);
}

#[test]
fn random_edits_agree_with_the_full_calculation_2() {
    random_edits(0xD1B5_4A32_D192_ED03);
}

#[test]
fn random_edits_agree_with_the_full_calculation_3() {
    random_edits(0x94D0_49BB_1331_11EB);
}

#[test]
fn random_edits_agree_with_the_full_calculation_4() {
    random_edits(0xBF58_476D_1CE4_E5B9);
}

/// Every version of every module, alone against the first versions of the others: each edit
/// direction there and back.
#[test]
fn every_version_and_its_reversal_agree_with_the_full_calculation() {
    let versions = versions();
    let first: Sources = versions
        .iter()
        .map(|(name, texts)| ((*name).to_string(), texts[0].clone()))
        .collect();
    let mut project = Project::new(&first);
    let mut coverage = Coverage::default();
    for (name, texts) in &versions {
        for text in texts {
            let mut state = first.clone();
            state.insert((*name).to_string(), text.clone());
            project.edit(&state);
            assert_same_as_full(&project, &state, &mut coverage);
            project.edit(&first);
            assert_same_as_full(&project, &first, &mut coverage);
        }
    }
    assert!(coverage.parse_errors > 0, "{coverage:?}");
}

/// `mod_00` … `mod_24`, each calling the one before it.
fn chain() -> Sources {
    (0..25)
        .map(|i| {
            let text = if i == 0 {
                "pub fn f(n: i64) -> i64 { return n + 1 }\n".to_string()
            } else {
                let last = i - 1;
                format!(
                    "use mod_{last:02}\npub fn f(n: i64) -> i64 {{ return mod_{last:02}.f(n) + {i} }}\n"
                )
            };
            (format!("mod_{i:02}"), text)
        })
        .collect()
}

const SELECTION_QUERIES: [&str; 5] = [
    "analyze_virtual_file",
    "lower_module",
    "prepare_native_module",
    "native_interface",
    "select_native_module",
];

/// Applies `edit` to the chain, checks its last module and returns how often each selection
/// query executed.
fn recomputed(project: &mut Project, state: &Sources) -> [usize; 5] {
    let executed = project.executed(|project| {
        project.edit(state);
        project.check("mod_24");
    });
    let mut coverage = Coverage::default();
    assert_same_as_full(project, state, &mut coverage);
    SELECTION_QUERIES.map(|query| executed.count(query))
}

/// An edit computes again only the modules whose inputs it changes, in the direction of the
/// `use` edges: importers, never dependencies.
#[test]
fn an_edit_recomputes_only_the_importers_it_reaches() {
    let clean = chain();
    let mut project = Project::new(&clean);
    let cold = project.executed(|project| {
        assert_eq!(project.check("mod_24"), []);
    });
    assert_eq!(cold.count("select_native_module"), 25);
    assert_eq!(recomputed(&mut project, &clean), [0; 5]);

    let edited = |name: &str, text: &str| {
        let mut state = clean.clone();
        state.insert(name.to_string(), text.to_string());
        state
    };

    // The last module has no importers. Editing its body must not rebuild any dependency-only
    // aggregate (`import_registry_cached`, `dependency_param_modes`, `dependency_native_context`)
    // or compute an unused `export_module` for the edited leaf module.
    let last = edited(
        "mod_24",
        "use mod_23\npub fn f(n: i64) -> i64 { return mod_23.f(n) * 7 }\n",
    );
    let leaf_executed = project.executed(|project| {
        project.edit(&last);
        project.check("mod_24");
    });
    assert_eq!(
        SELECTION_QUERIES.map(|query| leaf_executed.count(query)),
        [1; 5]
    );
    for dep_query in [
        "dependency_closure",
        "import_registry_cached",
        "dependency_param_modes",
        "dependency_has_generics",
        "dependency_native_context",
        "export_module",
    ] {
        assert_eq!(
            leaf_executed.count(dep_query),
            0,
            "leaf body edit should reuse {dep_query}: {:?}",
            leaf_executed.0
        );
    }
    let mut coverage = Coverage::default();
    assert_same_as_full(&project, &last, &mut coverage);
    recomputed(&mut project, &clean);

    // A body of the first module, and its position in the file, are not part of its summary.
    let body = edited("mod_00", "pub fn f(n: i64) -> i64 { return n * 5 }\n");
    assert_eq!(recomputed(&mut project, &body), [1; 5]);
    let moved = edited("mod_00", "\n\n\npub fn f(n: i64) -> i64 { return n * 5 }\n");
    assert_eq!(recomputed(&mut project, &moved), [1; 5]);
    recomputed(&mut project, &clean);

    // A new export changes the interface every importer may read.
    let added = edited(
        "mod_00",
        "pub fn f(n: i64) -> i64 { return n + 1 }\npub fn g() -> i64 { return 1 }\n",
    );
    let [_, _, _, _, selected] = recomputed(&mut project, &added);
    assert_eq!(selected, 25);
    recomputed(&mut project, &clean);

    // Native support of a middle module: its importers lose their callee, one after another.
    // The modules before it stay as they are, and no importer is type checked or lowered again.
    // The body prints nothing: output would also change where contracts may call the function.
    let unsupported = edited(
        "mod_12",
        "use mod_11\npub fn f(n: i64) -> i64 {\n    let rows: {i64: fn({u8: i64}) -> ()} = {:}\n    return mod_11.f(n) + rows.len\n}\n",
    );
    assert_eq!(recomputed(&mut project, &unsupported), [1, 1, 1, 1, 13]);
    assert_eq!(codes(&project.check("mod_12")), [("E4017", "mod_12.avo")]);
    assert_eq!(codes(&project.check("mod_24")), [("E4017", "mod_24.avo")]);
    assert_eq!(project.check("mod_11"), []);
    assert_eq!(recomputed(&mut project, &clean), [1, 1, 1, 1, 13]);
}

/// Two paths to one module: the shared module is computed once, and a change of its native
/// support reaches both.
#[test]
fn a_shared_dependency_is_selected_once_and_reaches_every_path() {
    let clean = sources(&[
        ("a", "pub fn f(n: i64) -> i64 { return n + 1 }\n"),
        ("b", "use a\npub fn f(n: i64) -> i64 { return a.f(n) }\n"),
        ("c", "use a\npub fn f(n: i64) -> i64 { return a.f(n) }\n"),
        (
            "d",
            "use b\nuse c\npub fn main() { println(b.f(1) + c.f(2)) }\n",
        ),
    ]);
    let mut project = Project::new(&clean);
    let cold = project.executed(|project| assert_eq!(project.check("d"), []));
    assert_eq!(cold.count("select_native_module"), 4);

    let mut broken = clean.clone();
    broken.insert(
        "a".to_string(),
        format!("pub fn f(n: i64) -> i64 {{\n{UNSUPPORTED}    return n\n}}\n"),
    );
    project.edit(&broken);
    for name in ["a", "b", "c", "d"] {
        let file = format!("{name}.avo");
        assert_eq!(codes(&project.check(name)), [("E4017", file.as_str())]);
    }
    project.edit(&clean);
    for name in ["a", "b", "c", "d"] {
        assert_eq!(project.check(name), []);
    }
    assert_same_as_full(&project, &clean, &mut Coverage::default());
}

/// An unsupported operation in an instance is found again after an edit that changes neither
/// the exports nor the interface of the generic function's module.
#[test]
fn a_generic_body_edit_reaches_the_programs_that_instantiate_it() {
    let app = "use lib\nstruct P { n: i64 }\nimpl lib.Shape for P {\n    fn area(self) -> i64 { return self.n }\n}\npub fn main() { println(lib.twice(P { n: 2 })) }\n";
    let lib = |body: &str| {
        format!(
            "pub trait Shape {{\n    fn area(self) -> i64\n}}\npub fn twice<T: Shape>(t: T) -> i64 {{\n{body}    return t.area() * 2\n}}\n"
        )
    };
    let clean = sources(&[("lib", &lib("")), ("app", app)]);
    let broken = sources(&[("lib", &lib(UNSUPPORTED)), ("app", app)]);
    let mut project = Project::new(&clean);
    for _ in 0..2 {
        project.edit(&clean);
        assert_eq!(project.check("app"), []);
        project.edit(&broken);
        assert_eq!(project.check("lib"), []);
        let reported = project.check("app");
        assert!(
            codes(&reported).contains(&("E4017", "lib.avo")),
            "{reported:#?}"
        );
        assert_same_as_full(&project, &broken, &mut Coverage::default());
    }
}

/// The diagnostics a program causes in a module it uses belong to the check of the program, and
/// a module between them reports what it causes itself.
#[test]
fn diagnostics_caused_in_a_dependency_are_reported_once() {
    let state = sources(&[
        (
            "lib",
            "pub fn same<T>(a: T, b: T) -> bool { return a == b }\n",
        ),
        (
            "mid",
            "use lib\npub fn go() -> bool {\n    let f = |x: i64| x + 1\n    return lib.same(f, f)\n}\n",
        ),
        ("app", "use mid\npub fn main() { println(mid.go()) }\n"),
    ]);
    let project = Project::new(&state);
    assert_eq!(project.check("lib"), []);
    assert_eq!(codes(&project.check("mid")), [("E4001", "lib.avo")]);
    assert_eq!(project.check("app"), []);
    assert_same_as_full(&project, &state, &mut Coverage::default());
}

/// Warnings do not hide the bodies that the host cannot compile.
#[test]
fn a_warning_does_not_stop_the_native_selection() {
    let state = sources(&[(
        "app",
        &format!(
            "@deprecated(note: \"x\")\nfn legacy() {{}}\npub fn main() {{\n    legacy()\n{UNSUPPORTED}}}\n"
        ),
    )]);
    let project = Project::new(&state);
    let reported = project.check("app");
    assert_eq!(
        codes(&reported),
        [("W4025", "app.avo"), ("E4017", "app.avo")]
    );
    assert_same_as_full(&project, &state, &mut Coverage::default());
}

/// `param_modes` ignores instances because they borrow every parameter.
#[test]
fn instances_of_generic_functions_borrow_their_parameters() {
    let state = sources(&[
        (
            "lib",
            "pub fn add<T>(xs: [T], x: T) -> [T] {\n    let mut ys = xs\n    ys.push(x)\n    return ys\n}\npub fn push(xs: [i64]) -> [i64] {\n    let mut ys = xs\n    ys.push(1)\n    return ys\n}\n",
        ),
        (
            "app",
            "use lib\npub fn main() { println(lib.add(lib.push([1]), 2).len) }\n",
        ),
    ]);
    let project = Project::new(&state);
    assert_eq!(project.check("app"), []);
    let (app, app_deps) = project.files["app"];
    let (lib, lib_deps) = project.files["lib"];
    let db = &project.db;
    let all = program_instances(db, app, app_deps);
    assert_eq!(all.list(db).len(), 1);
    let own = own_instances(db, lib, lib_deps, all);
    let program = &lower_module(db, lib, lib_deps, own).unwrap().program;
    let with_instances = avocet_mir::export_param_modes("lib", program);
    let without = param_modes(db, lib, lib_deps);
    assert_eq!(with_instances.len(), without.len() + 1);
    for (name, modes) in &with_instances {
        match without.get(name) {
            Some(known) => assert_eq!(modes, known, "{name}"),
            None => assert!(
                modes.iter().all(|m| *m == ParamOwnership::Borrowed),
                "{name}: {modes:?}"
            ),
        }
    }
}

/// Modules are identified by their canonical names, not by their paths or their place in the
/// import list; equal names of functions, methods and types in several modules stay apart.
#[test]
fn equal_declaration_names_in_several_modules_stay_apart() {
    let module = |body: &str| {
        format!(
            "pub struct Item {{\n    pub xs: [i64]\n}}\nimpl Item {{\n    pub fn get(self) -> i64 {{\n{body}        return self.xs.len\n    }}\n}}\npub fn make() -> Item {{ return Item {{ xs: [1] }} }}\n"
        )
    };
    let app = |uses: &str| {
        format!(
            "{uses}pub fn main() {{\n    println(x.make().get())\n}}\nfn other() {{\n    println(y.make().get())\n}}\n"
        )
    };
    let mut project = Project::default();
    for uses in ["use x\nuse y\n", "use y\nuse x\n"] {
        for (x, y) in [("", ""), (UNSUPPORTED, ""), ("", UNSUPPORTED)] {
            let state = sources(&[("x", &module(x)), ("y", &module(y)), ("app", &app(uses))]);
            project.edit(&state);
            assert_eq!(project.check("x").len(), usize::from(!x.is_empty()));
            assert_eq!(project.check("y").len(), usize::from(!y.is_empty()));
            let lines: Vec<_> = project
                .check("app")
                .iter()
                .map(|d| d.spans[0].line)
                .collect();
            let expected: &[usize] = match (x, y) {
                ("", "") => &[],
                (_, "") => &[4],
                _ => &[7],
            };
            assert_eq!(lines, expected, "{state:#?}");
            assert_same_as_full(&project, &state, &mut Coverage::default());
        }
    }
}

/// The header search path is an input: a header of the same name in another directory changes
/// the result, and going back restores it.
#[test]
fn a_changed_include_directory_is_not_served_from_old_results() {
    let root = std::env::temp_dir().join(format!("avocet_include_{}", std::process::id()));
    let mut include_dirs = Vec::new();
    for (name, header) in [
        ("one", "int answer(void);\n"),
        ("two", "int other(void);\n"),
    ] {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("avocet_probe.h"), header).unwrap();
        include_dirs.push(dir);
    }
    let state = sources(&[
        (
            "lib",
            "use c \"avocet_probe.h\" as probe\npub fn f() -> i32 { return ffi { probe.answer() } }\n",
        ),
        ("app", "use lib\npub fn main() { println(lib.f()) }\n"),
    ]);
    let set_dirs = |project: &mut Project, dir: &std::path::PathBuf| {
        for (_, deps) in project.files.clone().into_values() {
            deps.set_c_include_dirs(&mut project.db)
                .to(vec![dir.clone()]);
        }
    };
    let mut project = Project::new(&state);
    for dir in [0, 1, 0] {
        set_dirs(&mut project, &include_dirs[dir]);
        let mut fresh = Project::new(&state);
        set_dirs(&mut fresh, &include_dirs[dir]);
        for name in ["lib", "app"] {
            assert_eq!(project.check(name), fresh.check(name));
        }
        assert_eq!(project.check("lib").is_empty(), dir == 0);
    }
    std::fs::remove_dir_all(&root).unwrap();
}
