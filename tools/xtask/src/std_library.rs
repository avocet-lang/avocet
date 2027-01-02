//! Checks of the standard library declarations in this checkout.

mod bindings;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use avocet_diag::{Diagnostic, SourceFile};
use avocet_hir::stdlib::{self, Catalog};

/// A summary, or every problem found.
type Outcome = Result<String, Vec<String>>;

fn root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.ancestors().nth(2).expect("tools/xtask has a root");
    root.to_path_buf()
}

fn describe(problem: &Diagnostic) -> String {
    let location = problem.spans.first().map_or_else(String::new, |span| {
        format!("{}:{}:{}: ", span.file, span.line, span.col_start)
    });
    format!("{location}{}: {}", problem.code, problem.message)
}

/// The modules in `directory`, which must be the ones built into the compiler.
fn read_sources(directory: &Path) -> Result<Vec<(String, SourceFile)>, Vec<String>> {
    let fail = |error: std::io::Error| vec![format!("{}: {error}", directory.display())];
    let mut files = BTreeSet::new();
    for entry in std::fs::read_dir(directory).map_err(fail)? {
        let path = entry.map_err(fail)?.path();
        if path.extension().is_some_and(|extension| extension == "avo") {
            files.insert(path);
        }
    }
    let mut problems = Vec::new();
    let mut sources = Vec::new();
    for path in files {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let name = format!("stdlib/std/{stem}.avo");
                sources.push((format!("std.{stem}"), SourceFile::new(name, text)));
            }
            Err(error) => problems.push(format!("{}: {error}", path.display())),
        }
    }
    let found: BTreeSet<&String> = sources.iter().map(|(module, _)| module).collect();
    let embedded = stdlib::embedded_sources();
    let built_in: BTreeSet<&String> = embedded.iter().map(|(module, _)| module).collect();
    for module in found.difference(&built_in) {
        problems.push(format!(
            "'{module}' is not built into the compiler; add it to DECLARATIONS in crates/avocet-hir/src/stdlib.rs"
        ));
    }
    for module in built_in.difference(&found) {
        problems.push(format!("'{module}' has no file in {}", directory.display()));
    }
    if problems.is_empty() {
        Ok(sources)
    } else {
        Err(problems)
    }
}

fn read_catalog(directory: &Path) -> Result<Catalog, Vec<String>> {
    Catalog::read(read_sources(directory)?)
        .map_err(|problems| problems.iter().map(describe).collect())
}

pub fn check() -> Outcome {
    let catalog = read_catalog(&root().join("stdlib/std"))?;
    let mut problems = Vec::new();
    let (mut functions, mut types) = (0, 0);
    for module in catalog.modules() {
        functions += module.functions.len();
        types += module.types.len();
        match avocet_parser::format_source(&module.source) {
            Ok(text) if text == module.source.content() => {}
            Ok(_) => problems.push(format!("{}: run 'avocet fmt'", module.source.name())),
            Err(errors) => problems.extend(errors.iter().map(describe)),
        }
    }
    stdlib::install_development_catalog(catalog).map_err(|error| vec![error.to_string()])?;
    problems.extend(stdlib::contract_problems().iter().map(describe));
    // RFC-0026 stage 2: lower and verify every `std` module that contains Avocet function bodies
    // through HIR, MIR, and native selection.
    let installed = stdlib::catalog();
    let mut body_modules: Vec<(&str, &SourceFile, avocet_mir::MirProgram)> = Vec::new();
    let mut modes = avocet_mir::ImportedModes::new();
    for module in installed.modules().iter().filter(|m| m.has_bodies()) {
        let hir = avocet_hir::lower_std_module(&module.name, &module.source, &module.program, None);
        problems.extend(hir.diagnostics.iter().map(describe));
        if !hir.has_errors() {
            let generics = avocet_mir::CrossModuleGenerics::for_module(&module.name);
            let (mir, _) = avocet_mir::lower_module_with_generics_and_kernels(
                &module.source,
                &hir.program,
                &modes,
                &generics,
                &avocet_mir::ImportedKernelFns::new(),
            );
            problems.extend(mir.diagnostics.iter().map(describe));
            if !mir.has_errors() {
                modes.extend(avocet_mir::export_param_modes(&module.name, &mir.program));
                body_modules.push((module.name.as_str(), &module.source, mir.program));
            }
        }
    }
    if !body_modules.is_empty() {
        let refs: Vec<(&str, &SourceFile, &avocet_mir::MirProgram)> =
            body_modules.iter().map(|(n, s, m)| (*n, *s, m)).collect();
        let programs: Vec<_> = refs.iter().map(|(name, _, mir)| (*name, *mir)).collect();
        if let Err(error) = avocet_mir::call_site::verify_project(&programs) {
            problems.push(format!("internal compiler error: {error}"));
        }
        let native_diags = avocet_codegen_cranelift::native_codegen_diagnostics(&refs);
        problems.extend(native_diags.iter().map(describe));
    }
    if problems.is_empty() {
        Ok(format!(
            "stdlib/std is valid: {functions} functions, {types} types"
        ))
    } else {
        Err(problems)
    }
}

pub fn verify_bindings() -> Outcome {
    let catalog = read_catalog(&root().join("stdlib/std"))?;
    let problems = bindings::problems(&catalog, &bindings::Implementations::current());
    if problems.is_empty() {
        Ok(format!(
            "{} implementations match the declarations of stdlib/std",
            stdlib::bindings::BINDINGS.len() + stdlib::bindings::TYPE_BINDINGS.len()
        ))
    } else {
        Err(problems)
    }
}

/// Test targets that exercise the library through each way to run a program.
const TESTS: &[(&str, &[&str])] = &[
    ("avocet-hir", &["std_declarations_tests"]),
    (
        "avocet-cli",
        &[
            "stdlib_api_coverage_e2e",
            "stdlib_bodies_e2e",
            "stdlib_declarations_e2e",
            "stdlib_contracts_e2e",
        ],
    ),
];

/// Builds the compiler with the files of this checkout, apart from the normal build, and runs the
/// library tests with it.
pub fn test(extra: &[&str]) -> Outcome {
    check()?;
    let root = root();
    let target = root.join("target/xtask-std");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let run = |args: &[&str]| -> Result<(), Vec<String>> {
        let status = Command::new(&cargo)
            .args(args)
            .current_dir(&root)
            .env("CARGO_TARGET_DIR", &target)
            .status()
            .map_err(|error| vec![format!("cannot run cargo: {error}")])?;
        if status.success() {
            Ok(())
        } else {
            Err(vec![format!("'cargo {}' failed", args.join(" "))])
        }
    };
    run(&["build", "--package", "avocet-rt"])?;
    for (package, targets) in TESTS {
        let mut args = vec!["test", "--package", package];
        for target in *targets {
            args.extend(["--test", target]);
        }
        args.extend(extra);
        run(&args)?;
    }
    Ok(format!("the library tests passed in {}", target.display()))
}
