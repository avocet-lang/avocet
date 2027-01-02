# `Avocet.toml` Manifest Standard

This document defines every table and key of `Avocet.toml`, the manifest of an Avocet package or workspace: value types, defaults, how paths are resolved, how settings merge across packages, and the errors a manifest can produce. The Korean version is [`manifest.ko.md`](package-manifest.ko.md). `Avocet.lock` is outside this standard. Its format does not change.

## 1. File format

`Avocet.toml` is a subset of TOML 1.0:

- Tables `[name]` and dotted tables such as `[native.windows]` and `[dependencies.json]`.
- `[[native.build]]`, the only array of tables. Each header starts another item.
- `key = value`. The value is a basic string in double quotes (`"text"`, with `\"`, `\\`, `\n`, `\r`, `\t` escapes), an array of strings (`["a", "b"]`, which may span lines and end with a comma), or an inline table (`{ path = "../ui" }`, dependencies only).
- `#` starts a comment outside a string.

Integers, booleans, literal strings (`'...'`), other arrays of tables and top-level keys outside a table are not part of the standard and are rejected.

A manifest defines `[package]`, `[workspace]` or both. It may also contain `[dependencies]`, `[native]` and `[[native.build]]`. Any other table is an error.

## 2. `[package]`

| Key | Type | Default | Meaning |
| :--- | :--- | :--- | :--- |
| `name` | string | required | Package name. `std` and names that start with `std.` belong to the standard library and are rejected. Other packages use it as the dependency name. The module name is the package name with `-` replaced by `_`. Two packages of one graph may not map to the same module name. |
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

`[native]` describes the native libraries that a package's `use c` imports need. A build gathers the `[native]` settings of every package in the resolved graph, so an application does not repeat the settings of its dependencies, direct or transitive. These settings refer to libraries that already exist; [`[[native.build]]`](#6-nativebuild) builds one from C sources.

### 5.1 Keys

| Key | Type | Default | Meaning |
| :--- | :--- | :--- | :--- |
| `libs` | array of strings | not set | Libraries to link, by name as for `-l` (`"sqlite3"` is `sqlite3.lib`, `libsqlite3.dll.a` or `libsqlite3.a` on Windows and `libsqlite3.so`, `.dylib` or `.a` elsewhere). A name contains no path separator and is not empty. When set, even to `[]`, it replaces the library that this package's `use c` headers imply (`sqlite3.h` implies `sqlite3`). |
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

## 6. `[[native.build]]`

Each `[[native.build]]` item is one shared library that Avocet builds from the package's C or C++ sources. `build`, `run` and `test` build the items of every package in the resolved graph and link or load the result. A package cannot name a command, a compiler or a compiler option. The item needs `[package]` in the same manifest.

### 6.1 Keys

| Key | Type | Default | Meaning |
| :--- | :--- | :--- | :--- |
| `name` | string | required | Library name. It starts with an ASCII letter or `_` and continues with ASCII letters, digits, `_` or `-`. The file is `<name>.dll` on Windows and `lib<name>.so` on Linux. |
| `language` | string | required | `"c"` or `"cpp"`. |
| `kind` | string | required | `"shared"`. `"static"` is not supported yet. |
| `sources` | array of strings | required | The files to compile, at least one: `.c`, and with `language = "cpp"` also `.cpp`, `.cc` and `.cxx`. A `.c` file is always compiled as C. Patterns such as `*.c` are not supported, and a file may be listed once. |
| `include-dirs` | array of strings | `[]` | Directories searched for headers while the sources compile. |
| `defines` | array of strings | `[]` | Macros, as `"NAME"` or `"NAME=VALUE"`. |
| `standard` | string | `"c11"` or `"c++17"` | `"c11"` or `"c17"` for `"c"`; `"c++17"` or `"c++20"` for `"cpp"`. The `.c` files of a `"cpp"` item are compiled as C11. |
| `libs` | array of strings | `[]` | System libraries that this shared library links. A name is not empty, does not start with `-` or `@`, and contains no `/`, `\` or `:`. |
| `platforms` | array of strings | every platform | The target platforms the item applies to: `"windows"`, `"linux"`, `"macos"`. The list may not be empty or repeat a platform. |

Two items may share a name only if no platform gets both. That is how a library is declared with different settings per platform.

Paths follow [5.4](#54-paths). For the target platform, every `sources` entry must be an existing file and every `include-dirs` entry an existing directory. A package that is not a workspace member may include only headers of its own directory, the compiler and the system.

### 6.2 Relation to `[native]`

| Setting | Purpose |
| :--- | :--- |
| `[native] include-dirs` | where `use c` finds headers |
| `[[native.build]] include-dirs` | where the C and C++ sources find headers |
| `[native] libs` | libraries the program links |
| `[[native.build]] libs` | libraries the built shared library links |

The two `include-dirs` do not affect each other. The built library is not repeated in `lib-dirs`, `runtime-files` or `[native] libs`: the program links it and `build` copies it next to the executable. When a `use c` header implies a library with the name of an item of the same package, it means the built library. `-l` does not replace a built library.

The file names of the built libraries of a graph must differ from each other and from the names in `runtime-files`. Windows compares them without case.

### 6.3 Building

- Sources are built on Windows with MSVC and on Linux with a GNU toolchain, for the host only. When an item applies to another target or host, `build`, `run` and `test` fail with `NATIVE_TARGET_UNSUPPORTED`. `wasm32-wasip2` ignores the items, as it ignores `[native]`.
- `build --release` optimizes the library. `test` builds it unoptimized with debug information, like `build` without `--release`. `NDEBUG` is not defined in either profile.
- Sources are read as UTF-8 by MSVC.
- On Windows a library exports the functions marked `__declspec(dllexport)`. A library without exports is an error. It uses the dynamic C runtime (`/MD`) in both profiles, so a program needs the [Visual C++ Redistributable](https://learn.microsoft.com/cpp/windows/latest-supported-vc-redist) on the computer that runs it.
- On Linux an undefined symbol in the library is a link error.
- A function that Avocet calls has C linkage: C++ sources declare it `extern "C"`, and a header that both `use c` and C++ sources read puts that behind `#ifdef __cplusplus`.
- C++ exceptions and run-time type information are enabled. An exception that leaves a function called by Avocet is undefined behavior, so the library catches it.
- A C++ library uses the shared C++ runtime of the toolchain in both profiles: `MSVCP140.dll`, which the Visual C++ Redistributable installs, or `libstdc++.so`, whose version on the computer that runs the program must not be older than that of the build.
- `check`, `doc`, `pkg`, `build --emit-obj`, the language server and the MCP server never run a compiler. `check` reports errors in the items of the target platform and in their paths.
- The package's directory is not changed. The location of the results is not part of this standard.

### 6.4 Example

A package with C sources that need `user32` on Windows:

```toml
[package]
name = "terminal"
entry = "src/lib.avo"

[native]
include-dirs = ["native"]

[[native.build]]
name = "terminal_native"
language = "c"
kind = "shared"
platforms = ["windows"]
sources = ["native/terminal_native.c"]
libs = ["user32"]

[[native.build]]
name = "terminal_native"
language = "c"
kind = "shared"
platforms = ["linux"]
sources = ["native/terminal_native.c"]
```

## 7. Errors

A manifest error stops `check`, `test`, `run` and `build` with a message naming the manifest and the key. The codes of a failed native build are in the [CLI reference](../reference/cli.md#네이티브-빌드) (Korean).

| Error | Example |
| :--- | :--- |
| Unknown table or key | `[native.bsd]`, `lib_dirs = [...]`, `[package] author = "x"` |
| Wrong value type | `libs = "z"` (not an array), `name = 1` |
| Missing `name` | `[package]` without `name` |
| Neither `[package]` nor `[workspace]` | a file with only `[dependencies]` |
| `[native]` or `[[native.build]]` without `[package]` | a `[workspace]`-only manifest with a `[native]` table |
| Incomplete or repeated `[[native.build]]` item | an item without `sources`; two items named `"z"` for `linux` |
| Unsupported `[[native.build]]` value | `kind = "static"`, `sources = ["src/*.c"]` |
| `[[native.build]]` keys that do not fit the language | a `.cpp` source or `standard = "c++17"` with `language = "c"` |
| Invalid library name | `libs = ["lib/z"]`, `libs = [""]` |
| Path outside a dependency | `lib-dirs = ["../shared"]` or `sources = ["../z.c"]` in a `path` or `git` dependency |
| Missing path | a `lib-dirs` or `sources` entry for the target that does not exist |
| Conflicting runtime file | two packages ship different `mathx.dll` files |
| Conflicting library file name (`NATIVE_NAME_CONFLICT`) | two packages build `mathx`, or one builds it and another ships `mathx.dll` |
