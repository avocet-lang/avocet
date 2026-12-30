# `Avocet.toml` Manifest Standard

This document defines every table and key of `Avocet.toml`, the manifest of an Avocet package or workspace: value types, defaults, how paths are resolved, how settings merge across packages, and the errors a manifest can produce. The Korean version is [`manifest.ko.md`](package-manifest.ko.md). `Avocet.lock` is outside this standard. Its format does not change.

## 1. File format

`Avocet.toml` is a subset of TOML 1.0:

- Tables `[name]` and dotted tables such as `[native.windows]` and `[dependencies.json]`.
- `key = value`. The value is a basic string in double quotes (`"text"`, with `\"`, `\\`, `\n`, `\r`, `\t` escapes), an array of strings (`["a", "b"]`, which may span lines and end with a comma), or an inline table (`{ path = "../ui" }`, dependencies only).
- `#` starts a comment outside a string.

Integers, booleans, literal strings (`'...'`), arrays of tables and top-level keys outside a table are not part of the standard and are rejected.

A manifest defines `[package]`, `[workspace]` or both. It may also contain `[dependencies]` and `[native]`. Any other table is an error.

## 2. `[package]`

| Key | Type | Default | Meaning |
| :--- | :--- | :--- | :--- |
| `name` | string | required | Package name. Other packages use it as the dependency name. The module name is the package name with `-` replaced by `_`. Two packages of one graph may not map to the same module name. |
| `version` | string | `"0.1.0"` | Package version, recorded in `Avocet.lock`. |
| `edition` | string | `"2026"` | Language edition. |
| `entry` | string | `src/main.avo`, otherwise `src/lib.avo` | Entry file, relative to the manifest directory. The file must exist. |
| `exports` | array of strings | `[]` | Submodules other packages may `use`, as module paths relative to the entry file's directory (`"amounts"` is `src/amounts.avo`, `"geo.shapes"` is `src/geo/shapes.avo`). Each segment starts with a letter or `_` and continues with letters, digits or `_`. |

```toml
[package]
name = "pricing"
version = "0.2.0"
entry = "src/lib.avo"
exports = ["amounts", "geo.shapes"]
```

## 3. `[workspace]`

| Key | Type | Default | Meaning |
| :--- | :--- | :--- | :--- |
| `members` | array of strings | `[]` | Member package directories, relative to the manifest directory. Each needs its own `Avocet.toml` with `[package]`. |
| `default-member` | string | none | The member `build` and `run` use when no `--package` is given, written as its directory or its package name. `default_member` is accepted as an alias. |

A manifest with both `[workspace]` and `[package]` makes the root directory itself a member too. `check` and `test` cover every member. Dependencies of members are resolved but are not members.

```toml
[workspace]
members = ["ui", "counter"]
default-member = "counter"
```

## 4. `[dependencies]`

Each key is a dependency's package name. The value is a version string or an inline table. `[dependencies.<name>]` is the same as an inline table with the same keys.

| Key | Type | Meaning |
| :--- | :--- | :--- |
| `path` | string | Package directory, relative to the declaring manifest's directory. |
| `git` | string | Git repository URL. The package is the commit of a release tag. Its location in the cache is not part of this standard. |
| `tag` | string | Release tag of the `git` repository. Without it, the highest stable release tag is selected when the dependency is first locked. |
| `version` | string | Version requirement. A dependency with only a version is reserved for the central registry and is rejected until the registry is enabled. |

A dependency needs `path` or `git`. The dependency's own manifest must declare the same package name as the key.

A release tag is `MAJOR.MINOR.PATCH` or `MAJOR.MINOR.PATCH-PRERELEASE`, optionally preceded by `v`: `v1.2.0`, `0.1.4`, `v0.1.5-rc.1`. The pre-release part uses lowercase ASCII letters, digits, `-` and `.`. Versions are ordered by [Semantic Versioning 2.0.0](https://semver.org/). Any other `tag` is an error. A pre-release is selected only by a `tag` that names it. If the highest version has both a `v1.2.0` and a `1.2.0` tag, `tag` must name one of them.

`Avocet.lock` records the selected tag and its commit, and later builds use that commit even if the tag moves. A tag whose version differs from `[package].version` of its commit is a warning. The keys `branch` and `rev` are errors.

```toml
[package]
name = "app"

[dependencies]
ui = { path = "../ui" }
json = { git = "https://example.com/json.git", tag = "v1.2.0" }

[dependencies.geo]
path = "vendor/geo"
```

## 5. `[native]`

`[native]` describes the native libraries that a package's `use c` imports need. A build gathers the `[native]` settings of every package in the resolved graph, so an application does not repeat the settings of its dependencies, direct or transitive.

### 5.1 Keys

| Key | Type | Default | Meaning |
| :--- | :--- | :--- | :--- |
| `libs` | array of strings | not set | Libraries to link, by name as for `-l` (`"sqlite3"` is `sqlite3.lib` on Windows and `libsqlite3.so`, `.dylib` or `.a` elsewhere). A name contains no path separator and is not empty. When set, even to `[]`, it replaces the library that this package's `use c` headers imply (`sqlite3.h` implies `sqlite3`). |
| `lib-dirs` | array of strings | `[]` | Directories the linker searches. `run`, `test` and the JIT also load libraries from them. |
| `include-dirs` | array of strings | `[]` | Directories searched for `use c "header.h"`, after the importing file's directory. `check`, the language server and the MCP server use them too. |
| `runtime-files` | array of strings | `[]` | Files `build` copies next to its output, such as the DLL behind an import library. `run` and `test` load libraries from these files' directories. |

Keys are written with hyphens. `lib_dirs` and the other underscore spellings are errors.

### 5.2 Platform tables

`[native.windows]`, `[native.linux]` and `[native.macos]` take the same keys. A build uses `[native]` and the table of its **target** platform, not of the host:

| Target triple contains | Table |
| :--- | :--- |
| `windows` | `[native.windows]` |
| `linux` | `[native.linux]` |
| `apple`, `darwin` or `macos` | `[native.macos]` |
| anything else | none: `[native]` alone |

`check --target <TRIPLE>` and `build --target <TRIPLE>` select the specified target platform; `check` without `--target`, `test`, and `run` target the host. Any other platform name is an error.

### 5.3 Merging

Within one package, each list is the `[native]` entries followed by the platform table's entries. An entry that appears again is dropped; its first position stays. `libs` counts as set when either table sets it.

### 5.4 Paths

Paths in `lib-dirs`, `include-dirs` and `runtime-files` are relative to the directory of the manifest that declares them, never the current directory or the workspace root. `/` works on every platform. Absolute paths are allowed.

A package that is not a workspace member (a `path` or `git` dependency) may not point outside its own directory: after resolving `..`, every path must stay inside the package directory. Otherwise the build fails. Workspace members and the root package may point anywhere, including system directories.

For the target platform, every `lib-dirs` and `include-dirs` entry must be an existing directory and every `runtime-files` entry an existing file. Entries of other platforms' tables are not checked.

### 5.5 Propagation and order

The build collects the merged settings of every package in the resolved graph, direct and transitive dependencies included. Each list puts a dependent package before the packages it depends on, which is the order static linkers need. Entries repeated across packages keep their first position.

Command-line options come after the manifest settings:

- `-L DIR` and `-I DIR` are appended to `lib-dirs` and `include-dirs`.
- `-l NAME` is appended to `libs` and also replaces the header-implied libraries of every package.
- When a command-line entry equals a manifest entry, the command-line position wins: the manifest copy is dropped.

`runtime-files` from two packages that share a file name must have identical contents; otherwise `build` fails, naming both packages.

### 5.6 Run time

- `build` copies every `runtime-files` entry into the output's directory. On Linux and macOS the executable also searches its own directory (`$ORIGIN`, `@executable_path`) for libraries.
- `run` starts the program with the `lib-dirs` and the `runtime-files` directories added to `PATH` (Windows), `LD_LIBRARY_PATH` (Linux) or `DYLD_LIBRARY_PATH` (macOS).
- `test` and other JIT runs load each library from those directories. On Windows, the libraries a loaded DLL depends on are also searched in that DLL's directory.

### 5.7 Targets without native linking

`wasm32-wasip2` has no native linking. `[native]` does not apply to it, and a `use c` import keeps reporting its target diagnostic.

### 5.8 Example

A binding package that ships headers, an import library and a DLL:

```toml
[package]
name = "mathx-sys"
exports = ["raw"]

[native]
libs = ["mathx"]
include-dirs = ["include"]
lib-dirs = ["lib"]

[native.windows]
runtime-files = ["bin/mathx.dll"]

[native.linux]
runtime-files = ["lib/libmathx.so"]

[native.macos]
runtime-files = ["lib/libmathx.dylib"]
```

A package that only names a system library:

```toml
[package]
name = "zlib-sys"

[native]
libs = ["z"]

[native.windows]
libs = ["zlib"]
```

On Windows `libs` is `["z", "zlib"]`, because platform entries are appended. To use a different name per platform, set `libs` only in the platform tables.

An application that depends on a wrapper of `mathx-sys` needs no `[native]` of its own:

```toml
[package]
name = "calc"

[dependencies]
mathx = { path = "../mathx" }
```

## 6. Errors

A manifest error stops `check`, `test`, `run` and `build` with a message naming the manifest and the key:

| Error | Example |
| :--- | :--- |
| Unknown table or key | `[native.bsd]`, `lib_dirs = [...]`, `[package] author = "x"` |
| Wrong value type | `libs = "z"` (not an array), `name = 1` |
| Missing `name` | `[package]` without `name` |
| Neither `[package]` nor `[workspace]` | a file with only `[dependencies]` |
| `[native]` without `[package]` | a `[workspace]`-only manifest with a `[native]` table |
| Invalid library name | `libs = ["lib/z"]`, `libs = [""]` |
| Path outside a dependency | `lib-dirs = ["../shared"]` in a `path` or `git` dependency |
| Missing path | a `lib-dirs` entry for the target that does not exist |
| Conflicting runtime file | two packages ship different `mathx.dll` files |
