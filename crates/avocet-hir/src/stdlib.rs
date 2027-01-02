//! The public declarations of the standard library (RFC-0026).
//!
//! `stdlib/std/*.avo` is the only definition of the functions and types of the `std` modules. The
//! sources are built into the compiler. This module reads them once into a [`Catalog`], which the
//! type checker, the symbol index, the documentation, the LSP and the MCP server share. Methods
//! of built-in types are declared the same way in `builtin_methods/*.avo`.
//!
//! [`bindings`] names the implementation of each `extern` declaration.

pub mod bindings;
mod examples;
mod resolve;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::OnceLock;

use avocet_diag::{ByteSpan, Diagnostic, ErrorCode, SourceFile, SpanRole};
use avocet_parser as ast;
use sha2::{Digest, Sha256};

use crate::hir::{
    HirBlock, HirCallee, HirExpr, HirExprKind, HirProgram, HirStmt, HirStringPart, HirStruct,
    HirStructField, StructId,
};
use crate::ty::Ty;
use resolve::Names;

macro_rules! sources {
    ($prefix:literal, $root:literal: $($name:literal),+ $(,)?) => {
        &[$((
            concat!("std.", $name),
            concat!($prefix, $name, ".avo"),
            include_str!(concat!($root, $name, ".avo")),
        )),+]
    };
}

/// Module, path for diagnostics, and text.
type EmbeddedSource = (&'static str, &'static str, &'static str);

const DECLARATIONS: &[EmbeddedSource] = sources!(
    "stdlib/std/", "../../../stdlib/std/":
    "arena", "db", "env", "fs", "http", "io", "json", "math", "mime", "net", "par", "path",
    "process", "tensor", "time", "url"
);

const METHODS: &[EmbeddedSource] = sources!(
    "builtin_methods/", "builtin_methods/":
    "arena", "collections", "core", "db", "task", "tensor", "time"
);

/// A parameter of a [`Function`] or [`Method`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: Ty,
}

/// An `extern fn` or Avocet-body `fn` of a `std` module.
#[derive(Clone, Debug)]
pub struct Function {
    pub module: String,
    pub name: String,
    pub is_pub: bool,
    pub is_extern: bool,
    pub is_async: bool,
    pub generic_params: Vec<String>,
    /// Type parameter and trait.
    pub generic_bounds: Vec<(String, String)>,
    pub params: Vec<Param>,
    pub ret: Ty,
    pub contracts: Vec<ast::ContractClause>,
    /// The declaration without its contracts, on one line.
    pub signature: String,
    pub span: ByteSpan,
}

impl Function {
    pub fn qualified_name(&self) -> String {
        format!("{}.{}", self.module, self.name)
    }

    pub fn param_types(&self) -> Vec<Ty> {
        self.params.iter().map(|p| p.ty.clone()).collect()
    }

    /// The type of the function, for one that has no type parameters.
    pub fn concrete_signature(&self) -> Option<(Vec<Ty>, Ty)> {
        self.generic_params
            .is_empty()
            .then(|| (self.param_types(), self.ret.clone()))
    }
}

/// A `struct` or `extern struct` of a `std` module. Its name is qualified.
#[derive(Clone, Debug)]
pub struct Type {
    pub module: String,
    pub is_extern: bool,
    pub signature: String,
    pub def: HirStruct,
    /// The declaration in its module.
    pub span: ByteSpan,
}

/// A method of a built-in type, or a function of one such as `Pool.new`.
#[derive(Clone, Debug)]
pub struct Method {
    pub name: String,
    pub has_self: bool,
    pub is_mut_self: bool,
    pub is_async: bool,
    pub generic_params: Vec<String>,
    /// Without the receiver.
    pub params: Vec<Param>,
    pub ret: Ty,
    pub signature: String,
    pub documentation: String,
}

/// The methods of one built-in type.
#[derive(Clone, Debug)]
pub struct Receiver {
    pub module: String,
    /// The type as the documentation writes it: `str`, `[T]`, `std.arena.Pool`.
    pub name: String,
    pub generic_params: Vec<String>,
    pub methods: Vec<Method>,
}

/// One declaration file.
#[derive(Clone, Debug)]
pub struct Module {
    pub name: String,
    pub source: SourceFile,
    pub program: ast::Program,
    pub functions: Vec<Function>,
    pub types: Vec<Type>,
    /// Qualified names of the marker traits.
    pub traits: Vec<String>,
}

impl Module {
    /// Whether this `std` module contains at least one Avocet-body function (`fn`, not `extern fn`).
    pub fn has_bodies(&self) -> bool {
        self.functions.iter().any(|f| !f.is_extern)
    }
}

/// Every declaration of the standard library.
#[derive(Clone, Debug)]
pub struct Catalog {
    modules: Vec<Module>,
    /// Qualified name to the position in `modules` and in its `types`.
    types: HashMap<String, (usize, usize)>,
    receivers: Vec<Receiver>,
    /// Functions with their own syntax rules, such as `task.scope`, which no import provides.
    namespace_functions: Vec<(Function, String)>,
    /// SHA-256 hex digest of all `std` declaration/body sources in this catalog.
    fingerprint: String,
}

static CATALOG: OnceLock<Catalog> = OnceLock::new();

/// The standard library of this compiler.
pub fn catalog() -> &'static Catalog {
    CATALOG.get_or_init(|| match Catalog::read(embedded_sources()) {
        Ok(catalog) => catalog,
        // `cargo xtask std check` and the unit tests report this before a build is used.
        Err(problems) => panic!("invalid built-in standard library: {problems:#?}"),
    })
}

/// Makes `catalog` the standard library of this process, for tools that verify declarations
/// under development. It fails once the built-in library is in use. The `avocet` command never
/// calls it, so neither a file nor an option can replace its library.
pub fn install_development_catalog(catalog: Catalog) -> Result<(), &'static str> {
    CATALOG
        .set(catalog)
        .map_err(|_| "the standard library is already in use")
}

/// What is wrong in the contracts of the functions in [`catalog`].
pub fn contract_problems() -> Vec<Diagnostic> {
    crate::lower::std_contracts::contract_problems(catalog())
}

/// Checks the declarations and contracts of one standard library module (`module_name`) inside
/// `sources` without replacing the process-wide built-in [`catalog`].
///
/// Only diagnostics whose primary span belongs to `module_name`'s file are returned so edits to
/// one `stdlib/std/*.avo` file do not surface unrelated issues from sibling modules or
/// `builtin_methods/*.avo`.
pub fn check_module_declarations(
    module_name: &str,
    sources: Vec<(String, SourceFile)>,
) -> (Option<Module>, Vec<Diagnostic>) {
    let (catalog, mut problems) = Catalog::read_with_diagnostics(sources);
    let Some(module) = catalog.modules.into_iter().find(|m| m.name == module_name) else {
        return (None, Vec::new());
    };
    problems.extend(crate::lower::std_contracts::module_contract_problems(
        &module,
    ));
    if module.has_bodies() {
        let hir = crate::lower_std_module(&module.name, &module.source, &module.program, None);
        problems.extend(hir.diagnostics);
    }
    let target_file = module.source.name();
    problems.retain(|diag| {
        diag.spans
            .iter()
            .find(|span| span.role == SpanRole::Primary)
            .or_else(|| diag.spans.first())
            .is_some_and(|span| span.file == target_file)
    });
    (Some(module), problems)
}

/// The declaration files built into the compiler, with their modules.
pub fn embedded_sources() -> Vec<(String, SourceFile)> {
    DECLARATIONS
        .iter()
        .map(|&(module, path, text)| (module.to_string(), SourceFile::new(path, text)))
        .collect()
}

/// Whether `use name` names a module of the standard library.
pub(crate) fn is_module(name: &str) -> bool {
    // The methods of built-in types and the `task` namespace have no declaration file.
    matches!(name, "std" | "std.core" | "std.collections" | "std.task")
        || DECLARATIONS.iter().any(|(module, _, _)| *module == name)
}

pub(crate) fn function(module: &str, name: &str) -> Option<&'static Function> {
    catalog().function(module, name)
}

/// The `struct` named `name`, if values of it hold the declared fields.
pub fn data_struct(name: &str) -> Option<&'static HirStruct> {
    let ty = std_type(name)?;
    (!ty.is_extern).then_some(&ty.def)
}

pub fn std_type(name: &str) -> Option<&'static Type> {
    if !name.starts_with("std.") {
        return None;
    }
    catalog().std_type(name)
}

/// The built-in methods of `receiver`, a name as in [`Receiver::name`].
pub(crate) fn methods(receiver: &str) -> &'static [Method] {
    catalog()
        .receivers
        .iter()
        .find(|r| r.name == receiver)
        .map_or(&[], |r| r.methods.as_slice())
}

/// The built-in method `name` of values of the type `ty`.
pub fn builtin_method(ty: &Ty, name: &str) -> Option<&'static Method> {
    let receivers: &[&str] = match ty {
        Ty::Str => &["str"],
        Ty::List(_) => &["[T]"],
        Ty::Map { .. } => &["{K: V}"],
        Ty::Bool if name == "to_str" => &["number"],
        ty if ty.is_float() => &["number", "float"],
        ty if ty.is_numeric() => &["number"],
        Ty::Named { name, .. } => &[name],
        _ => &[],
    };
    receivers
        .iter()
        .flat_map(|receiver| methods(receiver))
        .find(|m| m.has_self && m.name == name)
}

/// The documentation comment of a declaration, such as `std.fs.read_text`.
pub fn documentation(qualified_name: &str) -> Option<&'static str> {
    static ALL: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    ALL.get_or_init(|| catalog().documentation())
        .get(qualified_name)
        .map(String::as_str)
}

/// The methods with `self` of `receiver`, in the order of the catalog.
pub(crate) fn method_names(receiver: &str) -> Vec<&'static str> {
    methods(receiver)
        .iter()
        .filter(|m| m.has_self)
        .map(|m| m.name.as_str())
        .collect()
}

/// The parameter types and result of a built-in method of a type with the arguments `args`.
pub(crate) fn method_signature(
    receiver: &str,
    method: &str,
    args: &[Ty],
) -> Option<(&'static Method, Vec<Ty>, Ty)> {
    let receiver = catalog().receivers.iter().find(|r| r.name == receiver)?;
    let found = receiver
        .methods
        .iter()
        .find(|m| m.has_self && m.name == method)?;
    let subst: HashMap<String, Ty> = receiver
        .generic_params
        .iter()
        .cloned()
        .zip(args.iter().cloned())
        .collect();
    let params = found
        .params
        .iter()
        .map(|p| p.ty.substitute(&subst))
        .collect();
    Some((found, params, found.ret.substitute(&subst)))
}

/// The public functions and methods that return a value of the built-in type `name`, for hints.
pub(crate) fn makers(name: &str) -> Vec<String> {
    fn mentions(ty: &Ty, name: &str) -> bool {
        match ty {
            Ty::Named { name: found, .. } => found == name,
            Ty::Optional(item) => mentions(item, name),
            Ty::Result { ok, .. } => mentions(ok, name),
            _ => false,
        }
    }
    let catalog = catalog();
    let functions = catalog
        .modules
        .iter()
        .flat_map(|m| &m.functions)
        .filter(|f| f.is_pub && mentions(&f.ret, name))
        .map(Function::qualified_name);
    let methods = catalog.receivers.iter().flat_map(|r| {
        r.methods
            .iter()
            .filter(|m| mentions(&m.ret, name) && !(m.has_self && r.name == name))
            .map(|m| format!("{}.{}", r.name, m.name))
    });
    functions.chain(methods).take(3).collect()
}

/// The usage examples of a declaration.
pub(crate) fn examples(qualified_name: &str) -> Vec<String> {
    examples::EXAMPLES
        .iter()
        .find(|(name, _)| *name == qualified_name)
        .map_or_else(Vec::new, |(_, list)| {
            list.iter().map(|text| (*text).to_string()).collect()
        })
}

impl Catalog {
    /// Reads `sources`, the files of the `std` modules named with them, or reports what they may
    /// not contain.
    pub fn read(sources: Vec<(String, SourceFile)>) -> Result<Self, Vec<Diagnostic>> {
        let (catalog, problems) = Self::read_with_diagnostics(sources);
        if problems.is_empty() {
            Ok(catalog)
        } else {
            Err(problems)
        }
    }

    /// Reads `sources` into a partial [`Catalog`] alongside every diagnostic found.
    pub fn read_with_diagnostics(sources: Vec<(String, SourceFile)>) -> (Self, Vec<Diagnostic>) {
        let mut problems = Vec::new();
        let mut parsed = Vec::new();
        let mut hasher = Sha256::new();
        let mut sorted_for_hash: Vec<(&str, &str)> = sources
            .iter()
            .map(|(m, s)| (m.as_str(), s.content()))
            .collect();
        sorted_for_hash.sort_unstable();
        for (module, content) in sorted_for_hash {
            hasher.update(module.as_bytes());
            hasher.update([0u8]);
            hasher.update(content.as_bytes());
            hasher.update([0u8]);
        }
        let fingerprint = format!("{:x}", hasher.finalize());
        for (module, source) in sources {
            let result = ast::parse(&source);
            problems.extend(result.diagnostics);
            parsed.push((module, source, result.program));
        }
        let names = Names::collect(parsed.iter().map(|(m, _, program)| (m.as_str(), program)));
        let mut catalog = Self {
            modules: Vec::new(),
            types: HashMap::new(),
            receivers: Vec::new(),
            namespace_functions: Vec::new(),
            fingerprint,
        };
        for (name, source, program) in parsed {
            catalog.add_module(name, source, program, &names, &mut problems);
        }
        for &(module, path, text) in METHODS {
            // `task` is a namespace of its own, which no `use` names.
            let module = if module == "std.task" { "task" } else { module };
            let source = SourceFile::new(path, text);
            let result = ast::parse(&source);
            problems.extend(result.diagnostics);
            catalog.add_methods(module, &source, &result.program, &names, &mut problems);
        }
        (catalog, problems)
    }

    pub fn modules(&self) -> &[Module] {
        &self.modules
    }

    pub fn module(&self, name: &str) -> Option<&Module> {
        self.modules.iter().find(|m| m.name == name)
    }

    /// SHA-256 hex digest of all embedded `std` module sources, for cache invalidation.
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// Every built-in type with methods.
    pub fn receivers(&self) -> &[Receiver] {
        &self.receivers
    }

    /// The functions of the `task` namespace, with their documentation.
    pub fn namespace_functions(&self) -> &[(Function, String)] {
        &self.namespace_functions
    }

    pub fn function(&self, module: &str, name: &str) -> Option<&Function> {
        let module = self.modules.iter().find(|m| m.name == module)?;
        module.functions.iter().find(|f| f.name == name)
    }

    pub fn std_type(&self, qualified_name: &str) -> Option<&Type> {
        let &(module, index) = self.types.get(qualified_name)?;
        Some(&self.modules[module].types[index])
    }

    fn add_module(
        &mut self,
        name: String,
        source: SourceFile,
        program: ast::Program,
        names: &Names,
        problems: &mut Vec<Diagnostic>,
    ) {
        let position = self.modules.len();
        let mut functions: Vec<Function> = Vec::new();
        let mut types = Vec::new();
        let mut traits = Vec::new();
        for item in &program.items {
            let mut problem = |span, message: String, label: &str| {
                problems.push(report(&source, span, message, label));
            };
            match item {
                ast::Item::ExternFn(f) => {
                    let scope = names.scope(&name, &f.signature.generic_params);
                    let function = function_of(&name, &source, f, &scope, &mut problem);
                    if functions.iter().any(|f| f.name == function.name) {
                        problem(
                            f.signature.name.span,
                            format!("'{}' is declared twice.", function.qualified_name()),
                            "a function has one declaration",
                        );
                    }
                    functions.push(function);
                }
                ast::Item::Fn(f) => {
                    let scope = names.scope(&name, &f.generic_params);
                    let function = body_function_of(&name, &source, f, &scope, &mut problem);
                    if functions
                        .iter()
                        .any(|existing| existing.name == function.name)
                    {
                        problem(
                            f.name.span,
                            format!("'{}' is declared twice.", function.qualified_name()),
                            "a function has one declaration",
                        );
                    }
                    functions.push(function);
                }
                ast::Item::Struct(s) | ast::Item::ExternStruct(s) => {
                    let scope = names.scope(&name, &s.generic_params);
                    let is_extern = matches!(item, ast::Item::ExternStruct(_));
                    let ty = type_of(&name, &source, s, is_extern, &scope, &mut problem);
                    if self
                        .types
                        .insert(ty.def.name.clone(), (position, types.len()))
                        .is_some()
                    {
                        problem(
                            s.name.span,
                            format!("'{}' is declared twice.", ty.def.name),
                            "a type has one declaration",
                        );
                    }
                    types.push(ty);
                }
                ast::Item::Trait(t) if t.methods.is_empty() && t.generic_params.is_empty() => {
                    traits.push(format!("{name}.{}", t.name.name));
                }
                ast::Item::Use(u) if names.import(&u.path).is_some() && u.foreign.is_none() => {}
                other => problem(
                    item_span(other),
                    "A standard library file can declare 'fn', 'extern fn', 'struct', \
                     'extern struct' and marker traits only."
                        .to_string(),
                    "the compiler does not build this declaration",
                ),
            }
        }
        self.modules.push(Module {
            name,
            source,
            program,
            functions,
            types,
            traits,
        });
    }

    fn add_methods(
        &mut self,
        module: &str,
        source: &SourceFile,
        program: &ast::Program,
        names: &Names,
        problems: &mut Vec<Diagnostic>,
    ) {
        let documentation = crate::index::index_module_documentation(module, source, program);
        let doc = |name: String| documentation.get(&name).cloned().unwrap_or_default();
        for item in &program.items {
            let mut problem = |span, message: String, label: &str| {
                problems.push(report(source, span, message, label));
            };
            match item {
                ast::Item::ExternFn(f) => {
                    let scope = names.scope(module, &f.signature.generic_params);
                    let mut function = function_of(module, source, f, &scope, &mut problem);
                    function.is_pub = true;
                    function.signature = format!("pub {}", function.signature);
                    let text = doc(function.qualified_name());
                    self.namespace_functions.push((function, text));
                }
                ast::Item::Trait(t) => {
                    let methods = t
                        .methods
                        .iter()
                        .map(|m| {
                            let params = t.generic_params.iter().chain(&m.generic_params);
                            let scope = names.scope(module, params);
                            Method {
                                name: m.name.name.clone(),
                                has_self: m.params.first().is_some_and(|p| p.is_self),
                                is_mut_self: m
                                    .params
                                    .first()
                                    .is_some_and(|p| p.is_self && p.is_mut),
                                is_async: m.is_async,
                                generic_params: idents(&m.generic_params),
                                params: m
                                    .params
                                    .iter()
                                    .filter(|p| !p.is_self)
                                    .map(|p| Param {
                                        name: p.name.name.clone(),
                                        ty: scope.resolve(&p.ty, &mut problem),
                                    })
                                    .collect(),
                                ret: m
                                    .return_type
                                    .as_ref()
                                    .map_or(Ty::Unit, |ty| scope.resolve(ty, &mut problem)),
                                signature: format!("pub {}", one_line(source.slice(m.span))),
                                documentation: doc(format!(
                                    "{module}.{}.{}",
                                    t.name.name, m.name.name
                                )),
                            }
                        })
                        .collect();
                    self.receivers.push(Receiver {
                        module: module.to_string(),
                        name: receiver_name(module, &t.name.name),
                        generic_params: idents(&t.generic_params),
                        methods,
                    });
                }
                other => problem(
                    item_span(other),
                    "A built-in method file can contain traits and 'extern fn' only.".to_string(),
                    "unexpected declaration",
                ),
            }
        }
    }

    /// The documentation of every declaration and method, by qualified name.
    pub fn documentation(&self) -> BTreeMap<String, String> {
        let mut all = BTreeMap::new();
        for module in &self.modules {
            all.extend(crate::index::index_module_documentation(
                &module.name,
                &module.source,
                &module.program,
            ));
        }
        for receiver in &self.receivers {
            for method in &receiver.methods {
                all.insert(
                    format!("{}.{}", receiver.name, method.name),
                    method.documentation.clone(),
                );
            }
        }
        for (function, text) in &self.namespace_functions {
            all.insert(function.qualified_name(), text.clone());
        }
        all
    }
}

/// The name that documentation uses for the type of a trait in `builtin_methods`.
fn receiver_name(module: &str, name: &str) -> String {
    match name {
        "Str" => "str".into(),
        "Number" => "number".into(),
        "Float" => "float".into(),
        "List" => "[T]".into(),
        "Map" => "{K: V}".into(),
        "Range" | "TaskScope" => name.into(),
        _ => format!("{module}.{name}"),
    }
}

fn idents(names: &[ast::Ident]) -> Vec<String> {
    names.iter().map(|name| name.name.clone()).collect()
}

/// `text` with each run of white space as one space.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn report(source: &SourceFile, span: ByteSpan, message: String, label: &str) -> Diagnostic {
    Diagnostic::builder(ErrorCode::E4036, message)
        .with_span(source.diagnostic_span(span, SpanRole::Primary, Some(label.to_string()), true))
        .build()
}

fn item_span(item: &ast::Item) -> ByteSpan {
    match item {
        ast::Item::Use(i) => i.span,
        ast::Item::Const(i) => i.span,
        ast::Item::Struct(i) | ast::Item::ExternStruct(i) => i.span,
        ast::Item::Enum(i) => i.span,
        ast::Item::Trait(i) => i.span,
        ast::Item::Impl(i) => i.span,
        ast::Item::Fn(i) => i.span,
        ast::Item::ExternFn(i) => i.span,
        ast::Item::Test(i) => i.span,
    }
}

fn function_of(
    module: &str,
    source: &SourceFile,
    decl: &ast::ExternFnDecl,
    scope: &resolve::Scope<'_>,
    problem: &mut dyn FnMut(ByteSpan, String, &str),
) -> Function {
    let sig = &decl.signature;
    for p in &sig.params {
        if p.is_mut || p.is_self || p.default.is_some() {
            problem(
                p.span,
                format!(
                    "Parameter '{}' of '{}' cannot be 'mut', 'self' or have a default value.",
                    p.name.name, sig.name.name
                ),
                "a built-in function takes plain values",
            );
        }
    }
    let end = sig.contracts.first().map_or(sig.span.end, |c| c.span.start);
    Function {
        module: module.to_string(),
        name: sig.name.name.clone(),
        is_pub: decl.is_pub,
        is_extern: true,
        is_async: sig.is_async,
        generic_params: idents(&sig.generic_params),
        generic_bounds: scope.bounds(&sig.generic_bounds, problem),
        params: sig
            .params
            .iter()
            .map(|p| Param {
                name: p.name.name.clone(),
                ty: scope.resolve(&p.ty, problem),
            })
            .collect(),
        ret: sig
            .return_type
            .as_ref()
            .map_or(Ty::Unit, |ty| scope.resolve(ty, problem)),
        contracts: sig.contracts.clone(),
        signature: one_line(source.slice(ByteSpan::new(decl.span.start, end))),
        span: decl.span,
    }
}

fn body_function_of(
    module: &str,
    source: &SourceFile,
    decl: &ast::FnDecl,
    scope: &resolve::Scope<'_>,
    problem: &mut dyn FnMut(ByteSpan, String, &str),
) -> Function {
    for p in &decl.params {
        if p.is_self {
            problem(
                p.span,
                format!(
                    "Parameter '{}' of '{}' cannot be 'self'.",
                    p.name.name, decl.name.name
                ),
                "a top-level standard library function has no receiver",
            );
        }
    }
    let end = decl
        .contracts
        .first()
        .map_or(decl.body.span.start, |c| c.span.start);
    Function {
        module: module.to_string(),
        name: decl.name.name.clone(),
        is_pub: decl.is_pub,
        is_extern: false,
        is_async: decl.is_async,
        generic_params: idents(&decl.generic_params),
        generic_bounds: scope.bounds(&decl.generic_bounds, problem),
        params: decl
            .params
            .iter()
            .map(|p| Param {
                name: p.name.name.clone(),
                ty: scope.resolve(&p.ty, problem),
            })
            .collect(),
        ret: decl
            .return_type
            .as_ref()
            .map_or(Ty::Unit, |ty| scope.resolve(ty, problem)),
        contracts: decl.contracts.clone(),
        signature: one_line(source.slice(ByteSpan::new(decl.span.start, end))),
        span: decl.span,
    }
}

/// Fast AST check: whether `program` may call any Avocet-body function of a `std` module.
/// Used by single-file CLI entry points to avoid compiling unused `std` modules while promoting
/// files that call `std` Avocet bodies into the multi-module pipeline.
pub fn uses_std_body_in_ast(program: &ast::Program) -> bool {
    let body_modules: Vec<&Module> = catalog()
        .modules()
        .iter()
        .filter(|m| m.has_bodies())
        .collect();
    if body_modules.is_empty() {
        return false;
    }
    let mut aliases: HashMap<&str, &str> = HashMap::new();
    for item in &program.items {
        if let ast::Item::Use(u) = item
            && u.foreign.is_none()
        {
            let path: String = u
                .path
                .segments
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
                .join(".");
            if let Some(m) = body_modules.iter().find(|m| m.name == path) {
                let alias = u
                    .alias
                    .as_ref()
                    .map(|a| a.name.as_str())
                    .or_else(|| u.path.segments.last().map(|s| s.name.as_str()));
                if let Some(alias) = alias {
                    aliases.insert(alias, m.name.as_str());
                }
            }
        }
    }
    let is_body_fn = |module: &str, name: &str| {
        body_modules.iter().any(|m| {
            m.name == module
                && m.functions
                    .iter()
                    .any(|f| f.is_pub && !f.is_extern && f.name == name)
        })
    };
    let check_field = |base: &ast::Expr, field: &ast::Ident| -> bool {
        match &base.kind {
            ast::ExprKind::Field {
                base: root,
                field: mod_name,
            } if matches!(&root.kind, ast::ExprKind::Ident(id) if id.name == "std") => {
                is_body_fn(&format!("std.{}", mod_name.name), &field.name)
            }
            ast::ExprKind::Ident(alias) => aliases
                .get(alias.name.as_str())
                .is_some_and(|module| is_body_fn(module, &field.name)),
            _ => false,
        }
    };

    fn walk_expr(expr: &ast::Expr, check: &dyn Fn(&ast::Expr, &ast::Ident) -> bool) -> bool {
        match &expr.kind {
            ast::ExprKind::Field { base, field } => check(base, field) || walk_expr(base, check),
            ast::ExprKind::Call { callee, args, .. } => {
                walk_expr(callee, check) || args.iter().any(|a| walk_expr(a, check))
            }
            ast::ExprKind::NamedArg { value, .. } => walk_expr(value, check),
            ast::ExprKind::Instantiate { base, .. } => walk_expr(base, check),
            ast::ExprKind::Binary { left, right, .. } => {
                walk_expr(left, check) || walk_expr(right, check)
            }
            ast::ExprKind::Unary { operand, .. } => walk_expr(operand, check),
            ast::ExprKind::Index { base, index } => {
                walk_expr(base, check) || walk_expr(index, check)
            }
            ast::ExprKind::ListLit(items) | ast::ExprKind::TupleLit(items) => {
                items.iter().any(|e| walk_expr(e, check))
            }
            ast::ExprKind::MapLit(entries) => entries
                .iter()
                .any(|e| walk_expr(&e.key, check) || walk_expr(&e.value, check)),
            ast::ExprKind::StructLit { fields, .. } => {
                fields.iter().any(|f| walk_expr(&f.value, check))
            }
            ast::ExprKind::StringInterp(parts) => parts.iter().any(|p| match p {
                ast::StringPart::Expr { expr, .. } => walk_expr(expr, check),
                ast::StringPart::Literal(_) => false,
            }),
            ast::ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                walk_expr(condition, check)
                    || walk_block(then_branch, check)
                    || else_branch.as_ref().is_some_and(|eb| match eb {
                        ast::ElseBranch::Block(b) => walk_block(b, check),
                        ast::ElseBranch::If(e) => walk_expr(e, check),
                    })
            }
            ast::ExprKind::Match { scrutinee, arms } => {
                walk_expr(scrutinee, check)
                    || arms.iter().any(|a| {
                        a.guard.as_ref().is_some_and(|g| walk_expr(g, check))
                            || walk_expr(&a.body, check)
                    })
            }
            ast::ExprKind::Block(b) | ast::ExprKind::AsyncBlock(b) | ast::ExprKind::FfiBlock(b) => {
                walk_block(b, check)
            }
            ast::ExprKind::Lambda { body, .. } => walk_expr(body, check),
            ast::ExprKind::Try(e) | ast::ExprKind::Old { inner: e, .. } => walk_expr(e, check),
            ast::ExprKind::Range { start, end, step } => {
                walk_expr(start, check)
                    || walk_expr(end, check)
                    || step.as_ref().is_some_and(|s| walk_expr(s, check))
            }
            ast::ExprKind::Return(Some(e)) => walk_expr(e, check),
            _ => false,
        }
    }

    fn walk_stmt(stmt: &ast::Stmt, check: &dyn Fn(&ast::Expr, &ast::Ident) -> bool) -> bool {
        match stmt {
            ast::Stmt::Let(s) => walk_expr(&s.value, check),
            ast::Stmt::Const(c) => walk_expr(&c.value, check),
            ast::Stmt::Assign(s) => walk_expr(&s.target, check) || walk_expr(&s.value, check),
            ast::Stmt::Return(s) => s.value.as_ref().is_some_and(|e| walk_expr(e, check)),
            ast::Stmt::Expr(e) => walk_expr(e, check),
            ast::Stmt::While(s) => walk_expr(&s.condition, check) || walk_block(&s.body, check),
            ast::Stmt::For(s) => walk_expr(&s.iterable, check) || walk_block(&s.body, check),
            ast::Stmt::Defer(s) => walk_expr(&s.body, check),
            ast::Stmt::Assert(s) => {
                walk_expr(&s.condition, check)
                    || s.message.as_ref().is_some_and(|m| walk_expr(m, check))
            }
        }
    }

    fn walk_block(block: &ast::Block, check: &dyn Fn(&ast::Expr, &ast::Ident) -> bool) -> bool {
        block.stmts.iter().any(|s| walk_stmt(s, check))
            || block
                .tail_expr
                .as_ref()
                .is_some_and(|e| walk_expr(e, check))
    }

    let walk_fn = |f: &ast::FnDecl| {
        f.contracts
            .iter()
            .any(|c| walk_expr(&c.condition, &check_field))
            || f.params.iter().any(|p| {
                p.default
                    .as_ref()
                    .is_some_and(|d| walk_expr(d, &check_field))
            })
            || walk_block(&f.body, &check_field)
    };

    program.items.iter().any(|item| match item {
        ast::Item::Fn(f) => walk_fn(f),
        ast::Item::Impl(imp) => imp.methods.iter().any(walk_fn),
        ast::Item::Test(t) => walk_block(&t.body, &check_field),
        ast::Item::Const(c) => walk_expr(&c.value, &check_field),
        ast::Item::Struct(s) => {
            s.fields.iter().any(|f| {
                f.default
                    .as_ref()
                    .is_some_and(|d| walk_expr(d, &check_field))
            }) || s
                .invariants
                .iter()
                .any(|inv| walk_expr(&inv.condition, &check_field))
        }
        _ => false,
    })
}

/// Exact set of embedded `std.*` modules whose Avocet-body functions are called by `programs`.
pub fn used_std_body_modules_in_hir(programs: &[&HirProgram]) -> Vec<String> {
    fn walk_expr(expr: &HirExpr, out: &mut BTreeSet<String>) {
        match &expr.kind {
            HirExprKind::Call { callee, args } => {
                match callee {
                    HirCallee::ImportedFunction { module, name, .. }
                        if module.starts_with("std.")
                            && function(module, name).is_some_and(|f| !f.is_extern) =>
                    {
                        out.insert(module.clone());
                    }
                    HirCallee::Method { receiver, .. }
                    | HirCallee::BuiltinClamp(receiver)
                    | HirCallee::BuiltinFloatUnary(_, receiver)
                    | HirCallee::BuiltinFloatMinMax { receiver, .. }
                    | HirCallee::Dynamic(receiver) => walk_expr(receiver, out),
                    _ => {}
                }
                for a in args {
                    walk_expr(a, out);
                }
            }
            HirExprKind::Binary { left, right, .. } => {
                walk_expr(left, out);
                walk_expr(right, out);
            }
            HirExprKind::Unary { operand, .. }
            | HirExprKind::Field { base: operand, .. }
            | HirExprKind::Try(operand)
            | HirExprKind::Old { inner: operand, .. } => walk_expr(operand, out),
            HirExprKind::Index { base, index } => {
                walk_expr(base, out);
                walk_expr(index, out);
            }
            HirExprKind::ListLit(items) | HirExprKind::TupleLit(items) => {
                items.iter().for_each(|e| walk_expr(e, out));
            }
            HirExprKind::MapLit(entries) => {
                for entry in entries {
                    walk_expr(&entry.key, out);
                    walk_expr(&entry.value, out);
                }
            }
            HirExprKind::StructLit { fields, .. } => {
                fields.iter().for_each(|f| walk_expr(&f.value, out));
            }
            HirExprKind::StringInterp(parts) => {
                for part in parts {
                    if let HirStringPart::Expr { expr, .. } = part {
                        walk_expr(expr, out);
                    }
                }
            }
            HirExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                walk_expr(condition, out);
                walk_block(then_branch, out);
                if let Some(e) = else_branch {
                    walk_expr(e, out);
                }
            }
            HirExprKind::Match { scrutinee, arms } => {
                walk_expr(scrutinee, out);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        walk_expr(g, out);
                    }
                    walk_expr(&arm.body, out);
                }
            }
            HirExprKind::Block(b) | HirExprKind::AsyncBlock(b) => {
                walk_block(b, out);
            }
            HirExprKind::Lambda { body, .. } => walk_expr(body, out),
            _ => {}
        }
    }

    fn walk_stmt(stmt: &HirStmt, out: &mut BTreeSet<String>) {
        match stmt {
            HirStmt::Let { value, .. } => walk_expr(value, out),
            HirStmt::Const(c) => walk_expr(&c.value, out),
            HirStmt::Assign { target, value, .. } => {
                walk_expr(target, out);
                walk_expr(value, out);
            }
            HirStmt::Return { value: Some(e), .. } | HirStmt::Expr(e) => walk_expr(e, out),
            HirStmt::While {
                condition, body, ..
            } => {
                walk_expr(condition, out);
                walk_block(body, out);
            }
            HirStmt::For { plan, body, .. } => {
                match &plan.source {
                    crate::hir::HirIterationSource::Expression(e) => walk_expr(e, out),
                    crate::hir::HirIterationSource::Range(r) => {
                        walk_expr(&r.start, out);
                        walk_expr(&r.end, out);
                        if let Some(step) = &r.step {
                            walk_expr(step, out);
                        }
                    }
                }
                walk_block(body, out);
            }
            HirStmt::Defer { body, .. } => walk_expr(body, out),
            HirStmt::Assert {
                condition, message, ..
            } => {
                walk_expr(condition, out);
                if let Some(m) = message {
                    walk_expr(m, out);
                }
            }
            HirStmt::Return { value: None, .. } => {}
        }
    }

    fn walk_block(block: &HirBlock, out: &mut BTreeSet<String>) {
        for s in &block.stmts {
            walk_stmt(s, out);
        }
        if let Some(e) = &block.tail_expr {
            walk_expr(e, out);
        }
    }

    let mut out = BTreeSet::new();
    for program in programs {
        for f in &program.functions {
            for c in &f.contracts {
                walk_expr(&c.condition, &mut out);
            }
            walk_block(&f.body, &mut out);
        }
        for imp in &program.impls {
            for m in &imp.methods {
                for c in &m.contracts {
                    walk_expr(&c.condition, &mut out);
                }
                walk_block(&m.body, &mut out);
            }
        }
        for t in &program.tests {
            walk_block(&t.body, &mut out);
        }
        for c in &program.consts {
            walk_expr(&c.value, &mut out);
        }
    }
    out.into_iter().collect()
}

fn type_of(
    module: &str,
    source: &SourceFile,
    decl: &ast::StructDecl,
    is_extern: bool,
    scope: &resolve::Scope<'_>,
    problem: &mut dyn FnMut(ByteSpan, String, &str),
) -> Type {
    if let Some(clause) = decl.invariants.first() {
        problem(
            clause.span,
            format!(
                "'{}' cannot have an invariant: the runtime creates its values.",
                decl.name.name
            ),
            "the runtime does not check it",
        );
    }
    let fields = decl
        .fields
        .iter()
        .map(|f| {
            if let Some(default) = &f.default {
                problem(
                    default.span,
                    format!("Field '{}' cannot have a default value.", f.name.name),
                    "the runtime creates the values of this type",
                );
            }
            HirStructField {
                is_pub: f.is_pub,
                name: f.name.name.clone(),
                ty: scope.resolve(&f.ty, problem),
                default: None,
                span: ByteSpan::default(),
            }
        })
        .collect();
    let text = source.slice(decl.span);
    Type {
        module: module.to_string(),
        is_extern,
        signature: one_line(text.split('{').next().unwrap_or(text)),
        def: HirStruct {
            id: StructId(0),
            is_pub: decl.is_pub,
            name: format!("{module}.{}", decl.name.name),
            generic_params: idents(&decl.generic_params),
            fields,
            invariants: Vec::new(),
            span: ByteSpan::default(),
        },
        span: decl.span,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An example belongs to a public declaration, and each public function has one.
    #[test]
    fn examples_belong_to_declarations() {
        let catalog = catalog();
        let mut declared = Vec::new();
        for module in catalog.modules() {
            for f in module.functions.iter().filter(|f| f.is_pub) {
                assert!(!examples(&f.qualified_name()).is_empty(), "{}", f.name);
                declared.push(f.qualified_name());
            }
            declared.extend(module.types.iter().map(|ty| ty.def.name.clone()));
            declared.extend(module.traits.iter().cloned());
        }
        let functions = catalog.namespace_functions().iter();
        declared.extend(functions.map(|(f, _)| f.qualified_name()));
        for (name, _) in examples::EXAMPLES {
            assert!(declared.iter().any(|d| d == name), "no declaration {name}");
        }
    }

    /// Everything public has a documentation comment.
    #[test]
    fn declarations_are_documented() {
        let catalog = catalog();
        let documentation = catalog.documentation();
        let mut missing = Vec::new();
        let mut need = |name: String| {
            if documentation
                .get(&name)
                .is_none_or(|text| text.trim().is_empty())
            {
                missing.push(name);
            }
        };
        for module in catalog.modules() {
            for f in module.functions.iter().filter(|f| f.is_pub) {
                need(f.qualified_name());
            }
            for ty in module.types.iter().filter(|ty| ty.def.is_pub) {
                need(ty.def.name.clone());
                for field in ty.def.fields.iter().filter(|f| f.is_pub) {
                    need(format!("{}.{}", ty.def.name, field.name));
                }
            }
            module.traits.iter().cloned().for_each(&mut need);
        }
        for receiver in catalog.receivers() {
            for method in &receiver.methods {
                need(format!("{}.{}", receiver.name, method.name));
            }
        }
        for (function, _) in catalog.namespace_functions() {
            need(function.qualified_name());
        }
        assert_eq!(missing, Vec::<String>::new());
    }
}
