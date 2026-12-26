use avocet_diag::SourceFile;

macro_rules! declarations {
    ($($name:literal),+ $(,)?) => {
        &[$((
            concat!("std.", $name),
            concat!("stdlib/std/", $name, ".avo"),
            include_str!(concat!("../../../stdlib/std/", $name, ".avo")),
        )),+]
    };
}

const DECLARATIONS: &[(&str, &str, &str)] = declarations!(
    "arena", "db", "fs", "http", "io", "json", "mime", "net", "par", "path", "process", "tensor",
    "time", "url"
);

pub(crate) fn is_module(name: &str) -> bool {
    // These namespaces have built-in APIs without separate declaration files.
    matches!(
        name,
        "std" | "std.core" | "std.collections" | "std.env" | "std.math" | "std.task"
    ) || DECLARATIONS.iter().any(|(module, _, _)| *module == name)
}

/// Embedded standard library declarations for documentation generation.
pub fn sources() -> impl Iterator<Item = SourceFile> {
    DECLARATIONS
        .iter()
        .map(|&(_, path, text)| SourceFile::new(path, text))
}
