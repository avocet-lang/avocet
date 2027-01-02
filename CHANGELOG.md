# Changelog

Published release changes to **Avocet (`.avo`)** are documented in this file. Plans and release gates are in [`docs/roadmap/`](docs/roadmap/README.md). The weekly log of Weeks 1–98 is archived in [`docs/archive/legacy-milestones/weekly-changelog-week01-98.md`](docs/archive/legacy-milestones/weekly-changelog-week01-98.md).
Avocet follows [Semantic Versioning 2.0.0](https://semver.org/).

## [0.1.9] - Unreleased

Release 0.1.9 makes the declarations of the standard library its only definition. The compact language specification is `v0.4.24`.

### Added

- **Checked contracts of library functions ([RFC-0026](docs/rfcs/0026-avocet-stdlib-and-builtin-bindings.md)).** A `requires` or `ensures` that the standard library declares is checked on every backend, and a violation points at the call in your program. `std.par.map` and `zip_map` now also check the length of their result.
- **Documentation of every library API.** `avocet doc --stdlib`, the language server and MCP show the functions, types and methods that the compiler accepts, with the same signatures. `std.env`, `std.math`, `json.encode`, `io.eprint`, `net.Stream` and the methods of lists, maps and strings were missing. The language server showed wrong types for some methods, such as `index_of`.
- **Literals of library structs.** `url.Url { ... }` and the other library structs whose fields are all public can be built like your own.

### Changed

- **Built-in types are read-only from outside.** Building a value of `Pool`, `Id`, `Duration`, `net.Stream` or another built-in type with a literal, assigning to its fields, or taking it apart in a pattern is `E4037`. `pool.len = 3` passed `check` before, and a field that the type does not declare, such as `stream.fd`, did too; that is now `E4008`. `extern struct` outside the standard library is `E4036`.
- **No packages named `std`.** A package or dependency named `std`, or whose name starts with `std.`, is an error in `Avocet.toml`. Rename the package.
- **Clearer errors for `std.par` calls.** A wrong number of arguments is `E4003` and a wrong type is `E4001`, instead of `E4017`.
- **Every unsupported library call on WebAssembly.** `check --target wasm32-wasip2` names the unsupported library functions of each function, not only the first one of the program.

### Removed

- **Documentation of functions that did not exist.** `std.par.sum_i64`, `scale_add`, `dot_f64` and four others, and `std.arena.ArenaSlot`, were documented but could not be used.

### Fixed

- **Byte files in WebAssembly.** `fs.read_bytes` and `fs.write_bytes` read and wrote wrong bytes on `wasm32-wasip2`.

## [0.1.8] - Unreleased

Release 0.1.8 builds the C and C++ sources of packages, selects Git dependencies by release tag, allows function calls in contract clauses, checks the contracts of trait methods and every change of a record with an `invariant`, and fixes many programs that `check` or a backend rejected or compiled wrongly. The compact language specification is `v0.4.23`.

### Added

- **Editor Git dependency diagnostics.** LSP and MCP distinguish a missing lockfile (`E4033`), an outdated lock (`E4034`), and an unavailable snapshot (`E4035`) at the import, with a command to restore the dependency. Analysis remains offline and read-only.

- **C and C++ sources in packages ([RFC-0029](docs/rfcs/0029-native-build-support.md)).** A package declares C or C++ sources in `[[native.build]]` of `Avocet.toml`, and `avocet build`, `run` and `test` compile them into a shared library and link it, also in Git dependencies. This needs Visual Studio 2019 16.8 or later on Windows, or GCC or Clang on Linux; macOS, cross-compilation and static libraries are not supported yet. C++ is C++17 or C++20, may be mixed with C, and uses the shared C++ runtime; on Linux `AVOCET_CXX` selects its compiler. Unchanged sources are not compiled again. Earlier releases reject a manifest with this table. See the [build guide](docs/guides/avocet-build.md#c-소스-빌드).
- **Function calls in contract clauses ([RFC-0030](docs/rfcs/0030-contract-clause-calls.md)).** `requires` and `ensures` can call built-in operations and functions without side effects, such as `requires s.starts_with("a")` or `requires positive(n)`, with the same result on every backend. Such clauses passed `check` and then failed to build. Indexing, bitwise operators, `??`, `if`, `match`, enum values with a payload and string interpolation also work. A call that is not allowed reports `E4030` at the call and at its cause.
- **`return` in closures passed to built-in methods ([RFC-0017](docs/rfcs/0017-functional-iteration-and-early-termination.md)).** A `return` in a closure written inline in `map`, `filter`, `count`, `fold`, `find`, `any`, `all`, `sort_by` or `map_err` ends that call of the closure, as it does in a closure value. It was `E4015`; `?` still is.
- **Text of every number type in WebAssembly.** `f32`, `f64` and `u64` values can be printed, interpolated and converted with `to_str`, and `to_fixed` works, with the same text as on native targets. These were build errors. A format spec such as `"{x:.2}"` is still `E4017`.
- **Trap messages in WebAssembly.** A program writes the message of the native executable to standard error before it stops, with the count and types of `E3024`, the bounds of `E3025` and the location of `E3023`. Running out of memory or frame stack is reported too. Only the name of the trap function in the host's backtrace showed the cause before. A module without `main` that prints nothing still has no WASI import and writes no message.
- **`old(...)` in WebAssembly.** Postconditions that read entry values now compile for `wasm32-wasip2`, and a violated `ensures` traps as `E3013`.

### Changed

- **Native runtime selection.** Development builds prefer the runtime matching the program's Debug or Release profile and report a same-target fallback with `--verbose`. Packaged builds use their bundled runtime, and `AVOCET_RT_DIR` is an explicit override. Workspace build caches track the selected runtime.

- **Smaller programs and faster links.** Release packages contain a static runtime built with link-time optimization, and programs leave out the parts of it that they do not use, such as HTTP, TLS and GPU code. A program that only calls `println` is under 1 MB on Windows and Linux; it was about 19 MB on Linux. On Windows, LLVM `lld-link` links programs when it is installed, otherwise MSVC `link.exe`; `AVOCET_LINKER` selects `lld` or `msvc`.

- **Windows native linking.** The distributed static runtime is linked directly with MSVC; building an Avocet program no longer invokes `rustc` or requires the Rust version used to build the package. Named libraries retain the previous MSVC and MinGW import-library search rules.

- **Git dependencies use release tags ([RFC-0032](docs/rfcs/0032-tag-based-git-dependencies.md)).** This breaks existing manifests. A `git` dependency is the commit of a version tag such as `v1.2.0`: the highest stable one, or the one that `tag` names. `branch` and `rev`, and the options `--branch` and `--rev` of `pkg add`, are errors. Replace them with `tag`, or use a `path` dependency for unreleased changes.
- **`avocet pkg update` selects releases.** It moves Git dependencies without `tag` to the highest stable release and prints `Updated terminal v0.1.3 -> v0.1.4`. When a locked tag names another commit, builds keep the locked commit; only `avocet pkg update <NAME>` accepts the new one.
- **Lockfile version 3.** `Avocet.lock` records the tag and commit of each Git package. The next online command converts version 1 and 2 files and keeps the locked commits. It fails and asks for `avocet pkg update <NAME>` when a locked commit has no release tag. Earlier releases cannot read version 3.
- **Smaller package cache.** `.avocet/deps/` holds one read-only copy of each package in `snapshots/<name>@<tag>/` and no Git repositories. The sources are downloaded once more after the upgrade; `.avocet/deps/` can be deleted. A changed, added or deleted file in a snapshot is now reported as `SOURCE_INTEGRITY` with `--offline` and `--frozen` too.
- **Private struct fields ([RFC-0028](docs/rfcs/0028-struct-field-visibility.md)).** This breaks existing code. A struct field without `pub` can be named only in the module that defines the struct. Reading, assigning or initializing it in another module, or converting its struct to or from JSON there, is `E4011`. Mark the field `pub`, or add a function to the defining module.
- **Private fields in WASM components.** `check` and `build` for `wasm32-wasip2` report `E4017` for an exported struct with a private field, also in a program of one module. Mark every field `pub`, or remove `pub` from a struct that the host does not use.
- **No `pub` on enum variant fields.** It had no effect and is now `E1020`. Apply the suggested patch or delete it; `avocet fmt` reports the error and does not remove it.
- **MLIR analysis on request.** `avocet build --release` no longer runs the MLIR analysis behind the `MLIR->LLVM` summary line. `--verbose` runs it and prints the line; `--emit-llvm-ir` still runs it when Cranelift compiles the program. The backend, exit code, and output never depended on it.
- **Faster Debug builds of long functions.** The Cranelift backend keeps a value that is written once as an SSA value instead of a tracked variable, so the time for a function with many intermediate results no longer grows with the square of its length.
- **Faster checks of programs with many methods.** The compiler no longer searches every function for each method call, so the time grows with the size of the program instead of its square. `avocet check` of a 40,000-line program with many small types takes a third less time.
- **Fewer bounds checks in `sort_by`.** When the compiler proves that a merge stays inside its work lists, it moves strings, records and other heap elements without bounds checks ([RFC-0013](docs/rfcs/0013-sort-merge-element-moves.md)). Sorting 500,000 records took 3% less time on Linux x86-64. `avocet check` takes about 0.3 ms longer for each such sort.
- **Warning for very large functions (`W7001`).** `check`, `build`, `run`, `test`, and the language server report a function of more than 10,000 MIR instructions, because LLVM optimization time grows much faster than the length of a function.
- **WASM lowering diagnostics.** `build` reports source-located lowering failures like `check`, including AI-JSON and exit code 1 instead of the previous plain error and exit code 2. Internal and tool failures retain their existing handling.

### Fixed

- **Git settings of the current folder.** Reading the release tags of a dependency applied the `.git/config` of the folder that `avocet` ran in. Its settings could turn off the certificate check, replace the URL or run a command. Git now uses no repository except the temporary one that Avocet creates.
- **Unchanged lockfiles with CRLF.** Avocet no longer rewrites an `Avocet.lock` that differs only in its line endings. On Windows, a build made Git list the file as modified.
- **Line numbers of manifest and lockfile errors.** Errors in `Avocet.toml` and `Avocet.lock` name the right line in files with comments or blank lines, which were not counted.
- **Rebuilds while the program runs.** On Linux and macOS, `avocet build` replaces a library beside the executable instead of overwriting it, which could crash a program that was using it.
- **Choice of Visual Studio tools for static libraries.** Avocet finds `lib.exe` with the installed Visual Studio's default tools instead of comparing version folders as text.
- **Numeric trap locations.** Runtime messages for `E3020`, `E3021`, `E3024` and `E3025` include the source line and column; shift errors point to the operator.

- **Duration units in workspaces.** A workspace module that calls `time.sec`, `time.ms`, `time.us` or `time.ns` links again. Debug and Release builds failed with an unresolved `avocet_mod_..._fn_ns` symbol.
- **Build cache of workspaces that use Python.** `avocet build` and `avocet run` reuse an unchanged workspace that has a `use py` import. They compile again when the build would find another `.pyi` stub or other contents in one. Any `use py`, even in a file outside the build or in a string or comment, turned the cache off.
- **LLVM object cache across modules.** A Release build of a workspace compiles only the modules whose code changed. Adding a record to one module, or turning `--verbose` on or off, recompiled nearly every module after it.
- **Updates of large records and tuples in LLVM Release.** `--release` compiles functions that update a record or tuple of more than 64 words (512 bytes) with a string, list or other managed field. The build failed with `LLVM Release cannot lower`.
- **Records and lists copied while another task releases them.** In LLVM Release, an update of a record or list shared between tasks no longer leaks the original when its other owner releases it during the copy.
- **Failed checks in tasks under `avocet test`.** A list index out of range, an invalid shift count, or invalid `clamp` bounds in a spawned task now reports its location and values as outside a task. `E3023` had neither, `E3024` showed the count as `unknown`, and `E3025` showed both bounds as 0.
- **Iterative release of deep closure and container chains on native targets.** Dropping long chains of closures—directly or interleaved with lists, nested lists, maps, pools, tuples, records, enums, `Option`, or `Result`—no longer overflows the call stack in the JIT, Debug, or LLVM Release. `avocet_closure_drop`, managed-value `avocet_map_drop_v1`, managed-value `avocet_arena_drop`, `avocet_list_drop_closures`, and `avocet_list_drop_with_drop_at` now share the thread-local deferred-drop worklist, preserving FFI pinning, re-entrancy safety, shared ownership, cross-thread release, and a direct path for closures whose captures cannot form a chain.
- **C struct pointer field reads in LLVM Release.** Scalar and nullable pointer fields now use the target layout offset and match Cranelift, including reads after a C call changes the field.
- **Target-aware C header conditionals.** `use c` now follows the requested build target, shares macro and include-guard state across headers, and rejects indeterminate conditions when their possible declaration or state results differ. Target macros match clang C17 defaults (keeping macros that vary with build options, including the macOS deployment target, or between Clang 17–23 and MSVC releases indeterminate, without treating mode-inverting flags like `-fno-ms-extensions` as indeterminate); compiler-version ranges, dynamic built-in macros, and unresolved includes stay indeterminate when they can change the result. Macros that identify the compiler or target, such as `_WIN32`, stay known after an unresolved include. C17 trigraphs, line splicing, comments, empty object-like macros, simple function-like macro invocations, character constants, and signed integer conversions follow C preprocessing. The DLPack 1.3 header projects through its C enum branch without losing later declarations.
- **Length invariants in LLVM Release.** `invariant name.len > 0` read a parameter or local of the function that builds the record instead of the field, so valid records could trap with `E3014` and invalid ones could pass.
- **Parentheses in `avocet fmt`.** The formatter keeps the parentheses around a struct literal, and around a map literal or block that starts the expression, in the head of an `if`, `while`, `for` or `match` and in contract clauses. It removed them, and the result no longer compiled. It also keeps those around range bounds and steps such as `0..(n ?? 9)`, whose removal changed the meaning.
- **Ranges with invalid bounds.** `for i in 0.0..3.0` and `(missing..3).enumerate()` report `E4001` or `E4002`. The compiler panicked.
- **Values read by `assert`.** `assert xs[0].flag` no longer releases `xs` before it reads the condition when that is the last use. It failed with `E3023` on native targets, and record or map fields were read after their release. A new record no longer reuses the memory of a record that a later `assert` reads.
- **Offline and frozen Git lockfile checksums.** `--offline` and `--frozen` no longer clear the checksum of a Git dependency in `Avocet.lock` or reject a valid lockfile with `LOCK_OUT_OF_DATE`.
- **Package changes after an interrupted command.** `pkg add` and `pkg remove` no longer fail forever with `failed to create recovery journal staging` after an earlier command was killed while it prepared its recovery journal. Leftover directories are removed under the workspace lock.
- **Package changes on Windows while files are scanned.** `pkg add` and `pkg remove` no longer fail with `failed to activate recovery journal` when another program, such as antivirus software, briefly opens a journal file. The rename is retried for up to 5 seconds; a lasting denial is still reported.
- **Aliased read-only and `mut` list arguments in C calls.** Passing the same list variable to both a read-only (`const T *`, `const void *`) and a `mut` (`T *`, `void *`) parameter of one C call now captures the read-only argument in a temporary reference before the call so `make_unique` copies the `mut` buffer once. Both buffers stay pinned across the call and the temporary is released afterward; non-overlapping calls remain zero-copy. C code that passed the same list twice expecting in-place updates through identical pointers now receives distinct buffers and should take a single `mut` parameter instead.
- **Calls between modules in MCP and LSP ([RFC-0015](docs/rfcs/0015-incremental-mcp-native-selection.md)).** `avocet_check` and the language server reported `E4017` for valid programs that call a generic function of another module, or a method of another module that takes ownership of its receiver. They now report what `avocet check` reports, and `avocet_run_tests`, `avocet_apply_patch` and the **Run test** command run such programs.
- **Errors in generic functions of other modules in MCP and LSP.** An error that a file causes in another module by the types it passes, such as `==` on closures, is reported at its place in that module instead of as `E4017` at the call. Editors show it at the `use` line with a link. When `avocet_apply_patch` changes another file, the response returns that file in `other_files`.
- **Files with warnings in MCP and LSP.** A warning no longer hides `E4017` or stops the file's tests from running.
- **Cyclic imports in MCP and LSP.** Mutual and self-referential `use` declarations—outside or inside a package, across two or more files—no longer panic the MCP server or emit spurious `E4017` diagnostics in the LSP. Both servers keep `VirtualDeps` acyclic using strongly connected components, report `E4002` at the cyclic `use` path, update diagnostics when an edit introduces or breaks a cycle, and keep unrelated modules cached.
- **`std.par` kernel function calls, floating-point `min`/`max`, `clamp`, and `check` parity.** `std.par.map`, `zip_map`, and `reduce` kernels now support floating-point `min`/`max` (preserving NaN propagation and signed-zero ordering), integer and floating-point `clamp` (`E3025`), integer bitwise operators and checked shifts (`E3024`), narrow unsigned `~`, local `const` declarations, and non-recursive pure-scalar user function calls (including cross-module functions, shadowed locals, left-to-right single argument evaluation, and early `return`s) across JIT, Debug, and LLVM Release via common MIR expansion. Recursive functions, host stdlib calls, and unsupported kernel constructs are now diagnosed in `check` (`E5010`/`E4017`) at their source locations instead of failing during code generation.
- **Recursive `enum` values in LLVM Release.** Removes the stale self-list-only guard in `lower.rs::native_enum_variant` so strict `--release` compiles direct, struct-variant, struct-mediated, struct-list-mediated, mutually recursive, generic, and `Option`/tuple/Map-mediated recursive enums through the shared `ReleasePlan` and iterative deferred-drop scanners (`avocet_drop_deferred`, `avocet_enqueue_deferred_child`, `avocet_list_drop_boxed`/`sized`, `avocet_map_drop_v1`) with zero Cranelift fallbacks, keeping existing `Column([Node<M>])` list-recursive release unchanged and diagnosing unsupported forms (polymorphic recursion, unsupported Map keys, stored scoped capabilities) at their source locations.
- **Comparisons read as type arguments.** `both(a < b, c > (d))` passes two comparisons. A `<` in an expression opens type arguments only when it is attached to the name before it.
- **Struct literals in the head of `if`, `while`, `for`, and `match`.** A struct literal inside call arguments, an index, a list, or `old(...)` no longer needs parentheses, and `avocet fmt` no longer adds them.
- **First key of a map literal.** A map literal can start with a negative number, a call, a field, or any other expression, such as `{-1: "below"}`. Only a literal or a name was accepted.
- **`T??` in types.** `i64??` is `(i64?)?`. The lexer reads `??` as one token, and the type parser rejected it.
- **Function types as type arguments.** `Pool.new<fn(i64) -> i64>()` and other calls accept a function type between `<` and `>`.
- **Chained tuple indexes.** `t.0.1` reads and assigns the element `(t.0).1`.
- **`return ()`.** A function that returns `()` can return the unit value, also from a call: `return log.add(line)`.
- **Literals in bit operations.** `let mask: u8 = 1 << 3` and `const MASK: u8 = ~5` take the declared width, as arithmetic does.
- **Large literals in conversions.** `f64(18446744073709551615)` and other conversions accept literals above the `i64` range as `u64`.
- **Direct output of `Duration`.** `println(d)` prints the text that `"{d}"` gives, such as `1.5s`.
- **Integer patterns.** A pattern literal that does not fit the matched type, such as `300` for a `u8`, is `E4001`. The arm could never run.
- **`old(...)` outside `ensures`.** It is now `E1027`. In a function body it returned the changed value, and in `requires` the build failed without a location.
- **Scope handles in function types.** `fn(i64) -> [TaskHandle<i64>]` is `E2044` (`E6010` for FFI types) on every target; it was `E4017` for the native ABI.
- **`mut` in trait implementations.** An implementation whose `self` or parameter differs from the trait in `mut` is `E4001`. A call through a bound could crash or change the caller's value.
- **`defer` inside a `defer` body.** It runs when the body ends; it was dropped without an error. After a `return` in a `defer` body, the `defer`s that are left still run.
- **Block values and `defer`.** A block that ends in a variable, such as `{ defer { n += 1 }  n }`, has the value from before the `defer` runs.
- **Closures that change the list they visit.** `any`, `all`, `find`, and `sort_by` visit the list as it was at the call. Clearing it gave a wrong answer, and pushing to it never ended.
- **Signature of `main`.** `check` reports `E4001` for a `main` with parameters or a return type other than `()` and `i32`. `-> str` was ignored, and parameters failed in the linker step without a location. Change `-> i64` to `-> i32`.
- **Duplicate methods in separate `impl` blocks.** The second definition, or a second implementation of a trait for one type, is `E4004` instead of `E4017` from the backend.
- **Number of type arguments.** `Holder<i64, str>` or a bare `Holder` for a type with one parameter is `E4003` with the expected number instead of `E4017`.
- **Type arguments on enum variants.** `Slot.Empty<i64>` is a value of `Slot<i64>`, and `Slot.Full<i64>` without a call is a constructor function.
- **`std.io.print` and `std.io.println`.** Both are listed in the specification and now work like the global functions.
- **`+=` on `str` and `Duration`.** `text += "b"` and `total -= time.ms(5)` work on variables, fields, elements, and map entries.
- **`return` in closures and `async` blocks.** `return` and `?` use the block's own result type. They were checked against the enclosing function, so a block with another type was `E4001`.
- **Nested optionals.** An `i64?` given where an `(i64?)?` is expected is wrapped once. It was stored as it was, so a stored `none` was read as an absent value and a present one crashed.
- **`Ok(1)` for a `Result<i64?, E>`.** The payload is wrapped as `Ok(Some(1))`. It was stored unwrapped, and reading it crashed. An existing `Result<i64, E>`, `[i64]`, tuple or map given where the parts are optional is now `E4001` instead of memory corruption.
- **Expected type in optional slots.** `let n: u8? = 5`, `let xs: [i64]? = []`, `let r: Result<i64, str>? = Ok(1)` and a lambda in a function slot compile. They needed an explicit `Some(...)`.
- **`push(3)` on a `[i64?]`.** List methods and `Pool.insert`/`set` wrap a plain value. They were `E4017`.
- **List methods on immutable values.** `push`, `pop`, `insert`, `remove` and `clear` need a mutable receiver (`E2042`), like the map and pool methods. They changed the caller's list through a read-only parameter and could free a captured list twice. Declare the variable with `mut`.
- **Order of constants.** A constant can use one that is declared later. It was `E4017` or stopped the whole test run.
- **Cyclic constants.** `check` reports `E4007` at the declaration. They passed when unused, and the build failed without a location.
- **Optional constants.** `const LIMIT: i64? = none` and `= 5` compile. They were `E4017` and `E4007`. `none ?? 3` compiles too.
- **`u64.to_str()`.** It returns the same text as `"{n}"`. It was `E4017`.
- **`sorted` on narrow elements.** `i8` to `i32`, `u8` to `u32`, `f32` and `bool` lists sort. They were `E4017`.
- **`Ok(none) == Ok(none)`.** Comparisons whose contents have no type of their own, also `Ok([]) == Ok([])`, compile. They were `E4017`.
- **`contains` and `index_of`.** They compare elements with `==`, so lists of records, tuples, enums, optionals and lists work. They were `E4014`.
- **`clone()`.** It works on every value type. It was `E4008` or `E4017`, although the `E2041` advice recommends it.
- **Narrow integers in JSON tuples.** `std.json.encode((level, true))` with a `u8` reads that `u8`. It read the bytes after it as well and wrote an unrelated number, and decoding such a tuple stopped the program.
- **Float to integer.** `i64(1e19)`, `i64(nan)` and `i8(nan)` raise `E3021` on every backend and in constants. They gave the nearest limit or `0`. WASM also checks `u64`.
- **`Duration` arithmetic.** `+`, `-`, `mul`, `abs`, `Instant.plus` and `since` raise `E3021` when the result is outside 64-bit nanoseconds. They wrapped in the JIT and in Debug builds, and `mul` wrapped in Release too.
- **`time.sec(n)` out of range.** A count that 64-bit nanoseconds cannot hold raises `E3021`. `time.sec(9223372036854775807)` was `-1s`.
- **`impl<T: Score> Ranked<T>`.** Every method of the impl can use the bound, and calling one checks it. The bound was ignored, and using it was `E4008`.
- **`T: Display`.** A value of such a type parameter can be printed and interpolated. It was `E4001`.
- **Bounds on structs and enums.** `struct Ranked<T: Score>` rejects a type argument that does not implement `Score` (`E4014`). The bound was ignored.
- **Function values in adapters.** `map`, `filter`, `fold`, `sort_by` and the other adapters take a stored closure, a variant constructor and another module's function. They were `E4001`. A function whose parameter type is not the element type is now `E4001`; it was accepted.
- **Standard library functions as values.** `let clean = std.path.normalize` works. It was `E4002`. An unknown name used as a value through a module alias is now `E4002`; it was accepted.
- **Generic traits.** `impl Convert<str> for Celsius` compares its methods with `T` as `str`. It was `E4001`. A wrong number of type arguments, and a generic trait in a bound, are now `E4003`.
- **Traits with the same method name.** A type can implement several traits that declare the same method, also from different modules, and a bound selects the method of its trait. The call was `E4017`. A direct call that only the traits declare is `E4008`.
- **Memory reuse of generic records.** A record could take over the memory of a dropped record with other type arguments, such as `Box<bool>` after `Box<i64>`, although their sizes differ.
- **Traits for built-in types.** `impl Doubled for i64` can be called, also for `str`, `[T]`, `T?`, maps, tuples, standard library types, types of other modules and generic types with fixed arguments (`Box<i64>`). These were `E4008`, `E4014` or `E4017`. A bound on an implementation is now checked where a type has to satisfy the trait. Methods of a built-in type without a trait, and `impl<T> Tr for T`, are `E4001`.
- **Functions of a type.** `Point.origin()` and `lib.Counter.new()` call the functions that an `impl` declares without `self`; they were `E4002` or `E4008`. Type arguments follow the function name (`Box.empty<i64>()`). A call on a value (`p.origin()`), which failed in the build, is `E4008` in `check`. A function named like a variant of its enum is `E4004`.
- **Handles passed by `mut`.** In a Debug build and in `avocet test`, a variable of type `Id<T>` or `Id<T>?` passed to a `mut` parameter held a wrong handle after the call.
- **`mut` parameters of closures.** `|x: mut i64| { x += 1 }` changed a copy, and the variable of the caller kept its value. The function type is written `fn(mut i64)`, and calls follow the rules of `mut` arguments. A closure with a `mut` parameter passed as `fn([T])` changes its own copy; it changed the list of the caller.
- **Functions with `mut` parameters as values.** `let step = increment` was `E4017` for `fn increment(x: mut i64)`. The value has the type `fn(mut i64)`, and calling it changes the variable passed.
- **Generic functions in `std.par` kernels.** A kernel that called `pick<T>` with numbers was `E5010` ("heap type 'T'"), and so was a kernel in a generic function. Both are checked with the type arguments of the call. A generic function of another module was `E4017` in a kernel.
- **Task scopes as parameters.** `s.spawn(..)` in a function that takes `s: TaskScope` was `E2044`. A helper now spawns in the scope of its caller. A `task.scope` inside another one can use the outer scope, which failed in the build. Assigning a `TaskHandle<T>` or `TaskScope` to a `mut` parameter, or returning one from a closure, is `E2044`.
- **Loops in `std.par` kernels.** A kernel could not use `while`, `for`, `match`, a `mut` variable or a contract, nor call a function that did (`E4017`). Such kernels now run as an ordinary loop on the CPU. A kernel that changes a captured variable is still `E4017`.
- **Failing tests stay alone.** A test with an error next to a closure or a generic call (`[1].flat_map(|x| [x])`) ended `avocet test` with "Cranelift JIT failed" and no location. Only that test fails now, with its own diagnostic.
- **Endless generic recursion.** A generic function that called itself with an ever larger type (`nest([value])` in `nest<T>(value: T)`) made `check` and `build` run until the memory was exhausted. It is `E4031` at that call. A generic call may now pass through any number of modules; more than 16 was an error without a location.
- **Deeply nested code.** Thousands of nested blocks or a chain of 2,000 calls ended the compiler with a stack overflow. Code of up to 8,192 levels compiles, and deeper code is `E1031` with its location. `avocet fmt` no longer hangs on about a hundred nested calls with closures.
- **Contracts of trait methods.** `requires` and `ensures` in a trait were ignored. Every implementation now inherits them, in direct calls and calls through the trait, so a program that broke one now stops with `E3012` or `E3013`. A `requires` in a trait implementation is `E4032`: move it to the trait. Errors inside the contracts of a trait are reported.
- **Contracts on methods of generic types in Release.** `impl<T> Box<T>` with a `requires` or `ensures` failed in `--release` with an error from clang.
- **Conditions of `invariant`.** A condition can now use everything a contract clause can: list lengths, `f32`, string order, options, tuples, nested fields, enums and pure functions. Native builds rejected these with `E4017`, and WASM rejected calls, `and`/`or` and nested fields. A condition with a side effect is `E4030`.
- **When an `invariant` is checked.** Updating a list or map field in place, changing a nested record, and changing a record in a list or map now check every record that contains the change. Programs that broke an invariant this way now stop with `E3014`.
- **Lists changed between task scopes.** A string added to a list that an earlier task had captured could be freed while tasks of the next scope still read it, and the program crashed.
- **Values captured by tasks.** A closure given to `s.spawn` or `task.timeout` can capture optionals, `Result` values, enums, tuples, generic records and lists of them. It failed with `E4017`, or with an internal error in `avocet test`. Maps, pools and function values still cannot cross a task boundary, and the error now names them.

## [0.1.7] - 2026-12-27

Release 0.1.7 completes structural equality on every backend, compiles host Release builds entirely with LLVM, and brings heap reclamation, maps, and most of the core language to WebAssembly. Its validation is in the [release gate](docs/reports/release-validation/v0.1.7-release-gate.md). The compact language specification is `v0.4.21`.

### Added

- **Structural equality on every backend (LANG-6, [RFC-0019](docs/rfcs/0019-structural-value-comparison.md)).** `==` and `!=` compare lists, records, tuples, enums, `Option`, `Result`, maps, and recursive records by value in the JIT, Debug, LLVM Release, and WASM. `Id<T>` compares by pool, slot, and generation. A comparison borrows its operands and does not allocate or change reference counts.
- **`avocet check --target <TRIPLE>`.** Reports what `wasm32-wasip2` does not support before a build, with the same `E4017` diagnostics and locations, and selects `[native.<platform>]` for native cross targets.
- **WebAssembly language support.** `wasm32-wasip2` lowers `?`, `defer`, `const`, trait methods, generic impls, and every native `str` method with the results of native code.
- **WebAssembly heap reclamation and maps.** One allocator with reference counting and typed release serves every guest heap type. Maps, map iteration, `enumerate`, and map equality now run on `wasm32-wasip2`.
- **Static library builds for library packages.** `avocet build` compiles a package without `main` into `<pkg>.lib` or `lib<pkg>.a` in Debug and Release.
- **Floating-point square root.** `std.math.sqrt(x)` and `x.sqrt()` accept `f32` and `f64` and round to nearest, ties to even.
- **Function values in WebAssembly.** `wasm32-wasip2` supports named functions and closures as guest values, including generic and cross-module references, heap captures, and storage in records and collections. Indirect calls preserve the ownership rules and traps of direct calls. Function values in public WIT signatures still report `E4017` in both `check` and `build`.

### Changed

- **CI runs every test again.** Linux, macOS, and Windows run the whole test suite, split into three jobs each, and CI no longer checks a committed local test report. `tools/run-local-tests.py` finds CI errors before a push and can run single checks, matching tests, or the tests that failed last time.
- **LLVM Release compiles the whole program ([ADR-0026](docs/adr/0026-strict-llvm-release-policy-and-async-lowering.md)).** `async` functions, `task.scope`, map contracts, `std.json`, and `std.time` now compile with LLVM. A host `--release` build fails with exit code 2 when LLVM is missing or a function cannot be lowered; `--allow-cranelift-fallback` restores the mixed build.
- **Private types in public signatures (`E4028`).** A public function, method, or trait method that names a private type of its module is now a compile error with suggested edits.
- **WIT name collisions (`E4027`).** Names that collide after conversion to kebab-case are reported in `check` and `build` with both source locations.
- **Dependency cache directories.** Git dependencies are stored under the package name and a short commit. `Avocet.lock` keeps the full commit.
- **Borrowed Map iteration in LLVM Release.** Direct traversal uses the starting Map snapshot and a fixed-size cursor. Destructuring and direct field reads avoid allocating a pair for each visited entry.
- **Faster Map copy-on-write.** Native maps with trivial inline values preserve bucket positions when copied and retain shared string key storage. WebAssembly skips scanning the copied entries when neither keys nor values need retaining.
- **Read-only inlined arguments.** The compiler avoids retaining and releasing heap arguments on each inlined call when it can prove the argument stays readable through its last use. Calls that need a snapshot still preserve the value at the point where the argument was evaluated.
- **Async calls require `await` (`E4029`).** Calling an `async fn`, an async standard-library function, `task.scope`, or `task.timeout` without `await` is now a compile error, and an async function cannot be used as a value. A cancelled task that made such a call read a missing result and could crash. The compiler suggests the edit; a synchronous caller, including `main`, becomes `async`. `s.spawn(|| f(x))`, `task.scope(|s| f(s))`, and `task.timeout(ms, || f(x))` stay valid, and the task now awaits the call. `await` also works in `test` blocks and in WASM components, and a trait method and its implementation must agree on `async`.

### Fixed

- **Self-assignment leaks.** `s = s` and assignments of a nested part, such as `xs = xs[0].children`, no longer leak the replaced heap value on any backend.
- **Local Git dependencies during other Git activity.** Resolving a dependency on a local repository no longer fails when another Git process, such as the background maintenance after a commit, removes a file in it. The repository is now fetched with Git instead of copied, so it must belong to the current user.
- **Evaluation order.** An operand keeps the value it had when it was evaluated, even if a later operand changes the variable. `xs == grow(xs)`, arithmetic, arguments, literals, interpolation, receivers, range bounds, and `match` used the changed value before.
- **Mutable places.** Record fields, list elements, and map entries can be nested, compound-assigned with every operator, and passed as `mut` arguments on every backend.
- **Async frames.** Async functions accept `mut` parameters and every type that a synchronous native function supports.
- **Memory safety.** Fixes stack values that escaped through borrowed call arguments or were overwritten in loops, a freed list read by callers of `mut [i64]` functions in LLVM Release, a leak when a `mut` heap parameter is replaced, and freed inputs of a fused `[f64]` dot product.
- **Mismatched optional equality.** Comparing `T?` with `T`, or optionals of different depths, is a type error in every command.
- **Abnormal exits on Windows.** `avocet run` reports exit codes such as `STATUS_DLL_NOT_FOUND` instead of returning 1 without a message.
- **Pinned lists in LLVM Release.** Updating an element of a list pinned with `ffi.pin` no longer overwrites the buffer that C keeps. The update goes to a copy, as in the JIT and Debug, for every scalar element type and through `mut` arguments and record fields.
- **Language server latency after an edit.** The server no longer analyzes unchanged modules again when one of several open files changes. Hover after an edit in a 10,000-line project takes about 2 ms instead of 31 ms.
- **Map value diagnostics.** Native `check`, `run`, and `build` reject callable types whose concrete record fields or enum payloads use unsupported Map keys. WASM `check` and `build` point to the storage site for unsupported Map layouts, including nested native-only resources.
- **Missing paths on the command line.** `avocet run`, `check`, `build`, `test`, `doc`, and `pkg` commands with `--manifest-path` now fail with `path '...' does not exist` when the given path is missing. They searched its parent directories before and acted on an unrelated package.
- **Foreign-module types in WASM WIT exports.** Public signatures, records, enums, and methods of the entry module on `wasm32-wasip2` now export transitively referenced `pub struct` and `pub enum` definitions from other modules and workspace packages into WIT using canonical module-qualified kebab-case names (e.g. `lib.Out` → `lib-out`, `geo.shapes.Sq` → `geo-shapes-sq`), keeping existing local and built-in WIT names unchanged and omitting unreferenced foreign types. Unsupported component ABI shapes report a single `E4017` at the offending entry declaration identically in `check` and `build`, foreign WIT name collisions report `E4027` pointing to both defining files, and canonical ABI adapters now preserve single-element tuple variants carrying records or tuples without leaking temporary payload shells.
- **Python FFI dynamic bridge in LLVM Release.** Host `--release` builds now compile `use py` module calls and attribute reads, `py.eval`, `py.available`/`free_threaded`/`version`, `py.as_buffer`/`as_writable_buffer`, `py.to_dlpack`/`from_dlpack`/`dlpack_to_list`, and `py.Object`/`PyError` methods without Cranelift fallback, matching JIT and Debug results, exceptions, pinning, GIL handling, and Perceus drops. Narrow-integer and `u64` Python arguments and return range checks (`OverflowError`) now agree across Cranelift and LLVM, and failed Python-to-list conversions release partially constructed lists and elements without leaking.
- **Inline `std.par` CPU kernels in LLVM Release.** Host `--release` builds run scalar `map`, `zip_map`, `reduce`, and fused float kernels without Cranelift fallback. Kernels retain checked arithmetic and the `E3012` length contract. Empty inputs skip the lambda, including expressions that could trap during SIMD setup. JIT and Debug kernels can also read a `const`, which failed with an internal error before.
- **Native contract entry snapshots.** Host LLVM Release compiles supported `old(...)` expressions without Cranelift fallback. Native backends preserve entry values of mutable strings, lists, and records and report failed postconditions as `E3013`. LLVM Release and WASM also check `ensures` when `?` returns early, which they skipped before, so programs that relied on a missed violation now stop.
- **Direct `i32` / `Id.index` / `Id.generation` / `Pool.len` string interpolation in LLVM Release.** `FnLowerer::place_avo_ty` now types `std.arena.Id.{index, generation}` as `u32` and `std.arena.Pool.len` as `i64`, so direct string interpolation of narrow signed/unsigned integers and arena handle fields compiles 100% with LLVM under strict `--release` (zero Cranelift fallbacks) and uses unsigned widening on WASM. Mixed-backend ABI tests now pin Cranelift functions via `AVOCET_TEST_CRANELIFT_FNS` rather than relying on `"{id.index}"`.
- **Calls into other modules on WASM.** `wasm32-wasip2` builds rejected every call of another module's function, method, or generic instance with an internal name and no source location. The component now contains the functions the program reaches in neighboring files and packages, and its WIT still lists only the entry module's declarations. An unsupported construct in another module is reported as `E4017` at its own source, and only if the program reaches it.
- **Constants as list indexes on native targets.** `xs[IDX]` with a `const` index was rejected with `E4017` for reads, writes, and compound assignments.
- **Constants of other modules.** WASM rejected every use of another module's `const`, native targets rejected constants made from one, and LLVM Release and WASM rejected contracts that read any constant. All targets now use the value the defining module evaluated, and overflow or division by zero in such an initializer is reported at compile time (`E3021`, `E3020`). A struct `invariant` may name a constant on native targets and always reads the one of its own module. WASM compared `u64` constants as signed numbers; it now compares them as unsigned.
- **Same-named methods with different ownership modes.** Calls use the receiver type to decide whether each argument is borrowed or consumed. JIT, Debug, and strict LLVM Release accept these calls, and WASM uses the same ownership rules when releasing their arguments.
- **Contract conditions in LLVM Release and WASM.** `requires` and `ensures` evaluated both sides of `and`/`or`, so `requires n == 0 or 10 / n > 0` trapped with `E3020` for zero, and compared `u64` values as signed numbers (WASM also `u32`), so `requires n < 5` accepted `18446744073709551615`. Both now match the JIT and Debug; programs that relied on a missed violation now stop. WASM also accepts contracts that combine comparisons of narrow integers.
- **`Duration.div` by any `i64` expression.** Native targets accepted only integer literals other than `0` and `-1` and rejected the rest with `E4017`. The JIT, Debug, LLVM Release, and WASM now divide by any `i64` value and trap with `E3020` for zero and `E3021` for the least duration divided by `-1`; WASM stopped without a code before.
- **Length contract of `std.par.zip_map`.** Lists of different lengths now trap with `E3012` in the JIT, Debug, Release, and GPU builds; the longer list was cut before. The check is left out only when the compiler proves the lengths equal. Programs that relied on the cut now stop. Native executables also print `E3012: contract precondition failed` for every unmet `requires`, which had no code before.
- **`invariant` checks on transitively reached structs.** Records obtained through an intermediate module without a direct `use` of the defining module now also propagate their definitions, methods, trait impls, and `invariant` checks across JIT, Debug, LLVM Release, WASM, MCP, and LSP. Programs that relied on the missing check now stop.

## [0.1.6] - 2026-12-25

Release 0.1.6 fixes correctness and memory-safety defects, implements Pool/Id generation exhaustion ([RFC-0023](docs/rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)), and unifies native value storage and release classification across all positions ([RFC-0025](docs/rfcs/0025-unified-value-storage-and-release.md)). Its validation is in the [release gate](docs/reports/release-validation/v0.1.6-release-gate.md). The compact language specification is `v0.4.20`.

### Added

- **Unified native `ReleasePlan` ([RFC-0025](docs/rfcs/0025-unified-value-storage-and-release.md), [DESIGN-MEM-011](docs/design/memory/release-plan.md)).** Promotes the MIR release graph to a position-neutral `ReleasePlan` shared by `check`, Cranelift, and MLIR/LLVM across locals, parameters, returns, fields, tuples, enums, lists, maps, pools, and closure captures. Adds `avocet_list_drop_with_drop_at` for nested boxed lists (`[[(i64, str)]]`, `[[i64?]]`, `[{str: i64}]`, `[[[i64]]]`), and supports `Duration`/`Instant` in tuples and enum payloads, narrow-integer `Option`/`Result` in enum payloads and pools, and generic record `Option`/`Result` in fields and enum payloads.
- **`ValueDescriptorV1` ABI for `Pool<T>` and `ClosureEnvV1` captures.** Migrates `Pool<T>` (`avocet_arena_*_v1`) and closure environments (`ClosureEnvV1`) to descriptor-based storage and release, enabling `Pool<Id<T>>`, `Pool<Id<T>?>`, `Pool<enum>`, multi-word `Tuple`/`Enum` payload boxes (`Id<T>`, `Id<T>?`), `[Id<T>?]` full LLVM Release lowering, and `Id<T>`/`Id<T>?` closure captures across Cranelift and LLVM.
- **Pool/Id generation exhaustion and `E3026` ([RFC-0023](docs/rfcs/0023-pool-id-identity-stability-and-generation-exhaustion.md)).** Retires slots after `Live(u32::MAX)` removal/`clear` using generation `0` so stale handles never alias newly inserted values, preserves generation and retired state across `clear`/COW/reallocation, and traps with `E3026` on slot or pool identity exhaustion across Runtime, Cranelift, LLVM, and WASM.
- **Front-end diagnostics for stored scope-bound types.** Rejects `ffi.View<T>`, `ffi.PinGuard<T>` (`E6010`) and `TaskHandle<T>`, `TaskScope` (`E2044`) inside `Option`, `Result`, tuples, records, enums, collections, and monomorphized generic instantiations in the MIR front end across all targets (including WASM), while continuing to allow `ffi.Ptr<T>?`, `Id<T>?`, and `TaskHandle<T?>`.
- **Automated non-Map type × position verification matrix.** `storage_matrix_e2e` verifies 54 concrete types × 9 non-Map positions (486 cells) across JIT (strict allocation audit), Debug AOT, and LLVM Release with zero fallback.

### Changed

- **Checked `u64` conversions across all backends.** Specifies and enforces range checks on every integer-to-integer conversion (`u64(negative)`, `i64(u64 > i64::MAX)`, narrow integer overflow → `E3021`), unsigned IEEE 754 `f32(u64)`/`f64(u64)`, and `[0.0, 2^64)` checked truncating `u64(f32)`/`u64(f64)` in `const_eval`, Cranelift, LLVM Release, and WASM.
- **Unified value-storage performance and runtime hot paths.** Eliminates duplicate `generation == 0` checks in Pool lookup/mutation, bypasses thread-local audit lookups when no audit scope is open, runs non-reentrant deferred drops directly, and adds a Cranelift-only trivial 1-word `Pool.set` register entry point (`avocet_arena_set_word_v1`) sharing the same `NativePool` state machine. LLVM Release Pool/`[str]` workloads recover within `+3%` of `0.1.5` while closure creation and calls improve by 17–40%.
- **Shallow pinning specification.** Clarifies in both specs and [FFI design](docs/design/runtime/ffi.md) that `ffi.pin` preserves only the pinned object's own address and bytes, foreign code receives addresses of bytes without Avocet-owned references (`str` bytes, C scalar list buffers), and rule 2 copies exposed bytes as well as records/tuples on re-entrant updates while opaque maps/pools update in place.
- **Removed fallback offset guessing.** Cranelift and WASM no longer guess field offsets when layout metadata is absent, fixing WASM component narrow-field boundary and duplicate-name field offset bugs.
- **Local test runs replace most CI tests.** `tools/run-local-tests.py` runs every test and speed measurement and writes `docs/reports/local-tests/`. CI runs the platform-dependent and release-critical tests and checks that the report matches the sources. Wall-clock limits are separate tests that CI does not run, and the slowest end-to-end tests are split per case.
- **Persistent cache invalidation.** Invalidates older Cranelift/LLVM persistent object caches and CLI build caches for the updated `Pool`, `ClosureEnvV1`, and tuple layout ABIs.

### Fixed

- **`invariant` checks on imported structs.** A struct literal of another module or package (`lib.Plain { n: 0 - 1 }`) now checks every `invariant` and traps with `E3014` in the JIT, Debug, and LLVM Release; it was built unchecked before. Tests run through MCP and the LSP check imported structs on construction and field assignment too, and JIT `E3014` diagnostics point at the `invariant` in the file that declares it. Programs that relied on the missing check now stop.
- **JIT relocation overflow on Map descriptors.** `avocet test` could panic when the allocator placed a Map descriptor more than 2 GiB from the generated code. JIT code now uses 64-bit addresses for local data as it does for functions.
- **Pinned object release, FBIP reuse, COW, and boxed-list leaks.** Parks pinned objects with zero RC on every release path (`avocet_drop_deferred_budget`, `avocet_enqueue_deferred_child`, boxed-element list drops) until final `avocet_pin_exit`, moves out of pinned unique objects in `avocet_drop_reuse_sized` and LLVM `avocet_cow_record`/`avocet_cow_bytes`, and drains deferred children on unpin, eliminating heap-use-after-free and memory leaks.
- **Zero-sized `()` record and tuple fields in LLVM and WASM.** Stops storing 0-byte `()` fields as a 1-word slot, fixing heap-buffer-overflow when `()` fields sat next to other fields or at the end of an allocation.
- **LLVM narrow-integer tuple fields in records.** Aligns LLVM Release with `ValueLayouts::record_layout` so fields like `(i32, u8)` no longer misread values across Cranelift and LLVM.
- **Retained C callback trap history leak.** Stores active callback trap metadata in `Slot` and bounds `released_traps` in `avocet-rt/src/callback.rs` to 4,096 FIFO entries while still reporting `E3022` for evicted generations.
- **Left-hand `none` and `Result` equality typing.** Removes `E4017` for `none == x`/`none != x` (including contracts and `Id<T>?`), types `Ok(1) == Err("e")` and `Err("a") == Err("a")` without `<error>` diagnostics, and fixes open binding inference (`let out = none`), LLVM `[()]` element stride, `[bool]` `push` fallback, and `let m = {:}` `E4017`.
- **Deterministic MCP cache testing.** Verifies `avocet_check` Salsa query reuse via executed `WillExecute` events instead of wall-clock thresholds.

## [0.1.5] - Not released

Release 0.1.5 implements the common generic Map architecture (LANG-7, [RFC-0008](docs/rfcs/0008-generic-map-value-storage.md)) and resolves the 0.1.4 Map performance regression. Its validation is in the [release gate](docs/reports/release-validation/v0.1.5-release-gate.md). The compact language specification is `v0.4.19`. It was not tagged or published separately; its changes were first published in 0.1.6.

### Added

- **Common generic Map value storage (LANG-7, [DESIGN-MEM-009](docs/design/memory/generic-map-value-storage.md)).** Native maps (`{K: V}` across Cranelift JIT, Debug AOT, LLVM Release, and mixed Cranelift/LLVM function and workspace module boundaries) store concrete values through a shared MIR `MapValuePlan` and `ValueDescriptorV1` / `avocet_map_*_v1` ABI rather than per-type `ValueKind` branches. Verified representative types include `unit`, narrow and full-width integers and floats, `bool`, `std.time.Duration`, `str`, function values, records, tuples, generic and recursive records, enums, `Option`, nested `Option`, `Result`, lists, nested string lists, nested maps, `Id<T>`, and `Id<T>?`.
- **Two-word `Optional` and `Result` tagged boxes.** `Option<Id<T>?>` (`Id<T>??`) and `Result` values with 16-byte payloads (`Result<Id<T>, E>`, `Result<T, Id<E>>`, `Result<Id<T>?, E>`) use 24-byte tagged boxes (`avocet_tagged_alloc`), preserving the existing 16-byte tagged box layout for 0–8 byte payloads. Map `get` and `remove` on `{K: Id<T>?}` distinguish absent (`none`), stored `none` (`Some(none)`), and stored ID (`Some(Some(id))`).
- **Unified support diagnostics.** `avocet check`, `run`, and `build` share `MapValuePlan` and report matching `E4017` source spans and structural reasons for unsupported value types (such as multi-word enum payloads) and unsupported `wasm32-wasip2` map operations.

### Changed

- **Map storage layout and PERF-5 recovery.** `NativeMap` stores one `ValueDescriptorV1` per map with `ZeroSized`/`Inline8`/`Inline16`/`Indirect` entry tables (8–32 bytes/entry on 64-bit, down from 88 bytes; 1M `i64` live memory 35.65 B/entry, matching Rust `HashMap<u64, u64>`). String-key `get`, `contains`, `remove`, and duplicate-key replacement perform borrowed lookups with zero temporary key allocations. Resolves the 0.1.4 Map slowdown against `v0.1.3` across both Windows and Linux Release benchmarks.
- **Deduplicated descriptors and unified v1 ABI.** Cranelift and LLVM reuse `(concrete type, ABI v1)` descriptors and clone/drop callbacks per module, emit `avocet_map_cow_owned_v1` for Map COW, remove legacy Map runtime symbols, and invalidate older persistent object cache packs.

### Fixed

- **Narrow Map value storage across mixed backends and JSON.** `bool` (1B), `u8` (1B), `i32`/`f32` (4B), and narrow integers use their `ValueLayouts` storage width consistently across Cranelift, LLVM, Runtime, and `std.json` decode/encode, fixing cross-backend `bool`/`f32` mismatches and unsigned narrow-integer sign extension on LLVM lookups.
- **Field-expression keys in Map assignments and FBIP reuse.** `m[key.field] = v` and nested key expressions are accepted and no longer allow FBIP to reuse `key` before reading its field.
- **Nested pattern-match transitive borrow use-after-free.** `avocet-mir` FBIP RC-pair elision now tracks transitive borrow sources across projections so nested patterns like `(Some(Some(before)), Some(Some(after)))` do not elide RC pairs before an outer tuple drop.
- **Linux `atexit` TLS teardown and Windows `.rlib` feature-marker scanning.** `avocet-rt` guards `DEFERRED_FREE_LIST` and counter dumps with `try_with` during process teardown; Cranelift's native linker checks compiled `ar` archive symbol tables/objects instead of raw `.rlib` bytes so `lib.rmeta` metadata does not cause false positives on Windows.

## [0.1.4] - Not released

Release 0.1.4 covers LANG-1, LANG-3 to LANG-5 and the LANG-6 attributes. Its validation is in the [release gate](docs/reports/release-validation/v0.1.4-release-gate.md). The compact language specification is `v0.4.18`. The `v0.1.4` tag has no GitHub Release; its changes were first published in 0.1.6.

### Known issues

- **Map performance regressed.** Inserting into and looking up a native Map is slower than in 0.1.3: 70–74% with integer keys and 24–42% with string keys in the release gate benchmarks. The cause is the generic Map value storage ABI. Release 0.1.5 restores the performance with the common Map implementation.

### Added

- **Map queries and iteration (LANG-1).** `m.contains(key)`, `m.get(key) -> V?`, `m.remove(key) -> V?` and `m.keys()` work on native targets. `for (key, value) in map` visits each entry of the Map as it was when the loop started exactly once, in no defined order; the body may change the Map.
- **List mutation (LANG-3).** `pop()` and `remove(index)` return `Some(value)` or `none`, `insert(index, value)` accepts `0..=len` and traps outside it, and `clear()` empties the list. They copy a shared list first. A `wasm32-wasip2` build reports `E4017` at each call.
- **Bitwise operators and checked numeric methods (LANG-4, [RFC-0022](docs/rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md)).** `~`, `&`, `^`, `|`, `<<`, `>>` and their compound assignments work on every integer type. A shift count outside `0..width` traps with `E3024`, and `clamp` with a NaN bound or `lo > hi` traps with `E3025`. Float `abs` returns `+0.0` for both zeros, and float `min`/`max` propagate NaN and order signed zeros.
- **Ranges and `enumerate` (LANG-5).** `for i in start..end by step` iterates a half-open range of any integer type without overflowing at the type's bounds; a zero step is a compile error or a run-time trap. `enumerate()` on a list, a range, `str.chars()` or a native Map yields `(i64, item)` pairs.
- On `wasm32-wasip2`, shifts, `clamp` and the `i64`, `u64`, `f32` and `f64` conversions compile and give the native results and trap codes. Printing a `f32`, `f64` or `u64`, `to_fixed` and float `to_str` are still build errors there.
- **Declaration attributes ([RFC-0020](docs/rfcs/0020-language-attributes.md)).** `@inline` asks the optimizer to inline a function outside loops as well, with the same safety checks as automatic inlining, and becomes LLVM `inlinehint` in Release builds. `@deprecated(since:, replacement:, note:)` and `@experimental(since:, note:)` make every use of a function, method, trait method, type, trait or constant warn (`W4025`, `W4026`) in the same module and across modules without failing the build. Unknown attributes, invalid arguments, unsupported targets and duplicates are `E4020`–`E4024`. `avocet fmt` sorts attributes, `avocet doc` shows the API status, and the language server tags deprecated uses and completions.

### Changed

- The Release warning about functions left to Cranelift groups them by cause (a method by name, a type, a module operation, C calls) with a count and up to three functions per line. `avocet build --verbose` and `avocet run --verbose` list every function with its reason.
- The build summary prints one category per line (`packages`, `object`, `time`, `MLIR->LLVM`, `LLVM -O3`, `backend`) instead of one long line, and its `time` line is the real elapsed time split into frontend, native check, code generation and link. `--verbose` also prints a per-stage wall-clock profile of `avocet build` and `avocet run` to stderr.
- Workspace builds are faster (the todo example: Release 7.7 s → 4.0 s, Debug 3.8 s → 2.9 s). Release runs `clang` for the modules in parallel and reuses the native check's exports instead of compiling every module with Cranelift an extra time to find them. A Git dependency is fetched only when its `rev`, `tag` or `branch` is not in the checkout yet, so a build no longer waits on the network every time.
- Workspaces with `[native]` settings or `use c` now use the build cache. Its key adds the native settings, the `-I`/`-l`/`-L` options, the tool environment variables (`AVOCET_CC`, `AVOCET_LLVM_CLANG`, `AVOCET_RT_DIR`, `AVOCET_C_INCLUDE_PATH`) and the size and modification time of the files under the header and library search directories. `avocet run` of a workspace builds into `target/<profile>/` like `build` and shares its cache, so an unchanged program starts without compiling. A repeated debug build of the todo example takes 25 ms instead of 2.6 s.
- Workspace Release builds keep each module's LLVM object in `target/release/llvm-objects` and skip `clang` for modules whose IR, compiler and `avocet` are unchanged; the `LLVM -O3` summary line reports `llvm-cache=k/m`. Editing only the todo example's own code cuts clang from 1.7 s to 0.45 s.
- Workspace rebuilds after an edit are faster (todo example: Debug 2.5 s → 1.85 s, Release 2.56 s → 2.07 s). Cranelift compiles the modules in parallel with the native check's exports instead of in dependency order; the native check's fixed point selects again only modules whose called imports changed (0.72 s → 0.38 s); and each generic MIR round lowers again only modules whose instances or called parameter modes changed.
- On Linux, `cc` links with `-fuse-ld=lld` when `ld.lld` is installed and `AVOCET_CC` is not set (todo example: 460 ms → 80 ms); the summary shows `linked by cc + lld`.
- Release builds generate `str.chars()`, `str.split(sep)` and `[str].join(sep)` with LLVM instead of leaving the calling function to Cranelift.
- `avocet build` and `avocet run` report warnings in every case ([ADR-0022](docs/adr/0022-build-and-run-diagnostic-reports.md)). The AI-JSON report of a successful `build` lists them, and a reused workspace build prints the warnings of the build it reuses. `run` writes compiler diagnostics to stderr before the program starts, so stdout holds only the program's output. With `--error-format ai-json`, the first stderr line is a one-line report, written even when there are no warnings. A compile error is still reported on stdout, with the warnings found before it, as `avocet check` reports it.
- Workspace builds keep the machine code of each Cranelift function in `target/<profile>/cranelift-objects` and reuse it while the function's Cranelift IR, target and flags are the same ([ADR-0023](docs/adr/0023-persistent-object-cache.md)). An edit recompiles only the functions whose code it changes, and a change of `@deprecated` or `@experimental` only reports new warnings. The `object` line shows `cranelift-cache=reused/defined` (todo example, Debug: one changed function 1.76 s → 1.44 s, 6557 of 6558 functions reused). The Release LLVM object cache uses the same checked pack format and removes its old `*.llvm-object` files.
- AOT trap reports number `trap_id` within each function, and Cranelift declares a function's strings, imports and helper references in a fixed order, so the same source gives the same object bytes.
- WebAssembly components keep mutable locals in WASM locals instead of allocating linear memory for each, and check integer multiplication without nested branches. Inlined code no longer runs slower than calls: a 20M-iteration benchmark of an `@inline` function took 968 ms against 775 ms before and now takes 765 ms against 760 ms.
- In workspace Release builds, LLVM compiles functions whose records hold records of modules their own module does not import, as Cranelift does. `.len` of a string, list or Map can be an interpolated part or a C call argument in LLVM functions.

### Fixed

- `println` of a `u32` on `wasm32-wasip2` prints the unsigned value; `4294967295` printed as `-1`. A compound `<<=` or `>>=` there discards the shifted-out bits and checks the count as `<<` does, instead of trapping with `E3021`.
- Reading through a Map lookup, as in `m[k].len`, `m[k].items.len`, `m[k].0` or `m[k].name`, releases the copy the lookup makes in Cranelift builds. It leaked once per read, and a heap field read through a record lookup leaked as well.
- A `wasm32-wasip2` build reports `E4017` at a List `pop`, `insert`, `remove` or `clear` call, as the specification says, instead of failing inside the WebAssembly encoder.
- An async function that never awaits compiles natively when it returns no value, when every branch of an `if` returns, or when it contains a `match`. The compiler stopped with an internal error, also for an `async fn main` without `await`.
- A binding that shadows another of the same name is a separate value in every backend. A native program could crash when an inner `b` and an outer `b` both called a mutating method such as `b.items.push(v)`, `wasm32-wasip2` rejected builtin methods on such names as unsupported, and an `ensures` clause in Release and WebAssembly read a local that shadowed the parameter it names, so a correct function could fail its contract.
- Native programs release the copy a list mutation makes. `push`, `insert`, `pop`, `remove` and `clear` through a record field (`b.items.push(v)`), and `pop` and `remove` on a local list literal, leaked the copied list each time the record or list had started on the stack.
- Native programs release a value that only the body of a `for` loop over a range updates. It leaked once per loop, whether the body changed a list, a field or a string.
- On `wasm32-wasip2`, `push` changes only the list it names. It used to write into the shared list, so after `let ys = xs` a `xs.push(2)` also grew `ys`, whether the list was a binding, a record field, a tuple element or a parameter. A push into a list that another binding shares now copies it first, as native code does.
- `std.time.Duration?`, `std.time.Instant?`, `Result` with either type, and optionals of lists of them compile natively again; since 0.1.2 they were `E4017`. Their boxes are now released: earlier versions leaked one for each `Some`, `Ok` or `Err`.
- `avocet check` reports `E4017` for a Map whose values are an optional enum, `Duration?` or `Instant?`. It accepted them before, and `test` failed with an internal error.
- Release builds generate `for (key, value) in map` loops and `Map.keys()` with LLVM instead of falling back to Cranelift for the whole function.
- Inlining a helper that ends in `if ... { return a } else { return b }` no longer makes the caller return early. Native programs that called such a helper in a loop printed nothing after the call.
- `avocet check` of a workspace prints each warning once instead of twice, and `avocet test --error-format ai-json` of a workspace includes warnings, as for a single file.
- An attribute before an expression or lambda is `E4022` instead of a chain of syntax errors, and `@deprecated()`/`@experimental()` are `E4021` like `@inline()`: write the attribute without parentheses.

## [0.1.3] - 2026-12-21

Release 0.1.3 covers the 0.1.3 performance and safety work. Its validation before the release is in the [W7 release candidate report](docs/reports/release-validation/0.1.3-w7-release-candidate.md).

### Added and improved

- MCP and LSP reuse workspace dependency resolution and project-index inputs across edits. The 10k Release slice-context gate now passes below 10ms.
- List index writes check bounds consistently with reads across native and WebAssembly paths.
- Native selection preserves cross-module generic trait callbacks while using the dependency-first fast path for closures without generic bodies.
- The compact language specification is `v0.4.17`.

## [0.1.2] - 2026-12-18

Release 0.1.2 addresses COR-1 through COR-6. See the [release gate](docs/reports/release-validation/v0.1.2-release-gate.md).

### Fixed

- WASM stops on a failed `requires` contract or checked integer operation and reports the corresponding trap code.
- Every signed and unsigned integer width checks arithmetic overflow (`E3021`). Integer division and remainder by zero report `E3020`. The signed minimum divided by `-1` overflows and its remainder is zero. Module and local `const` initializers report matching diagnostics in `check`, `run`, and `build`.
- Missing standard-library modules report `E4002`. Unsupported native map values report the same `E4017` in `check`, `run`, and `build`. The compiler no longer proposes replacing the unknown list method `pop` with `map`.
- Native code generation uses the ownership-aware control-flow graph for `u64` bodies and removes the legacy tree emitter.
- The compact language specification is now `v0.4.16`.

## [0.1.1] - 2026-12-16

Release 0.1.1 covers Weeks 85–98. The release gate results and a benchmark comparison with 0.1.0 are in [`docs/reports/release-validation/v0.1.1-release-gate.md`](docs/reports/release-validation/v0.1.1-release-gate.md).

### Added

- **More kinds of function values (Week 87).** A generic function with explicit type arguments (`ident<i64>`, `ui.text<Msg>`), another module's public function (`ui.double`) and a tuple variant constructor (`Msg.Set` as `fn(i64) -> Msg`) can be passed, stored and called like a function or a lambda.
- **Function values in records, enums and collections (Week 88).** Record fields (also of generic records such as `App<S, M> { update: fn(S, M) -> S }`), enum payloads, list elements, map values, tuples and optionals hold function values, which are called as `app.update(s, m)` or `(app.update)(s, m)`. A method named like a function value field of its type is `E4004`.
- **Parenthesized types (Week 88).** `(T)` groups a type, as `(x)` groups an expression, so an optional function value is written `(fn(i64) -> i64)?`. A one-element tuple type is `(T,)`; `(T)` used to mean a one-element tuple.
- **The Elm-style acceptance example (Week 88).** [`examples/elm`](examples/elm) replays messages through an `App<S, M>` that stores `update` and `view`, and renders a `ui.Node<Msg>` tree as text.
- **Type arguments inferred from the expected type (Week 89).** A generic call takes the type arguments its arguments leave open from a `let` annotation, `return`, parameter, struct field, list element, `if`/`match` branch or default, also through nested calls: `return ui.column([ui.text("a")])` in a function returning `ui.Node<Msg>` needs no `<Msg>`. Arguments inside lists, tuples and optionals bind type parameters too. The Elm example is now written without type arguments and compiles to the same instances.
- **Native library settings in `Avocet.toml` (Week 90).** A package declares its C libraries in a `[native]` table (`libs`, `lib-dirs`, `include-dirs`, `runtime-files`, with `[native.windows]`, `[native.linux]` and `[native.macos]` tables), and every application that depends on it, directly or transitively, finds the headers and links the libraries without `-I`, `-l` or `-L`. `build` copies the runtime files next to the executable, `run` and `test` load libraries from their directories, and the language server and MCP tools search the include directories. The format is specified in [`docs/spec/package-manifest.md`](docs/spec/package-manifest.md).
- **Lists cross to C without copying (Week 91).** A parameter that points to a C scalar takes an Avocet list of exactly the matching element type: `const int32_t *` is `[i32]` and `int32_t *` is `mut [i32]`, which follows the `mut` parameter rules (a `let mut` local, made unique before the call). The list is pinned for the call. Lists of 8-, 16- and 32-bit elements are now stored at their natural size.
- **C structs by value (Week 91).** `c_layout` structs from a header are built with struct literals (`fd.Vec2i { x: 1, y: 2 }`), and they are passed to and returned from C by value under the Windows x64, System V x86-64 and AArch64 calling conventions. Structs with bitfields, unions, fixed-length arrays or function pointer fields are reported with the field that prevents it.
- **C calls Avocet functions back (Week 92).** A C function pointer parameter takes a function or lambda when the API passes a `void *` user data next to it. The callback may use C integers, `bool`, `float`, `double` and pointers; it gets the user data in its first `void *` parameter, otherwise its last, or where `ffi.callback(f, user_data: N)` says when both are `void *`. The `fn(i64) -> i64` form of earlier releases is one case of this rule.
- **Retained callbacks (Week 92).** `let cb = ffi.callback(f)` keeps `f` for an API that stores the callback, until `defer cb.release()` (`W6030` when missing). C calling it after the release traps with the new `E3022`. A retained callback runs only on the thread that created it: calls from other C threads wait in a queue that `ffi.poll_callbacks()` runs in order, and a call that needs a return value blocks its C thread until then.
- **The Elm example talks to C (Week 92).** A `device` package builds a C input device through `[native]`. A device thread presses keys, asks a retained callback what they mean, and the example updates its model from those events.
- **The Windows executable has the Avocet icon.** `avocet.exe` embeds `assets/avocet.ico` as its application icon.

### Changed

- **A list passed to a non-const C pointer must be mutable (Week 91).** `int32_t *` and `unsigned char *` parameters are now `mut [T]`, so passing an immutable list (`let out: [u8]`, a `buf: [u8]` parameter) is `E2042`. Declare it `let mut` or `buf: mut [u8]`. The C function's writes are now visible only through that variable; other references keep the old values.
- **The user data of a C callback is no longer an argument (Week 92).** Avocet fills the `void *` next to a function pointer parameter, also when the callback is `none`. `sqlite3_exec(db, sql, none, none, none)` is now `E4003`; write `sqlite3_exec(db, sql, none, none)`.
- **Release builds use LLVM function by function (Week 93).** A single-file `--release` build used to fall back to Cranelift as a whole when any function used a type or operation the LLVM path lacked. It now compiles every function it can lower with LLVM `-O3` and the rest with Cranelift, and links both into one executable. The warning names each function left to Cranelift and why, and the summary reports `llvm-fns=k/n`. Sized integers, `f64` and `f32` with casts, `/` and `%`, string interpolation and methods, contracts, `mut` parameters, optionals, `Result` with `?` and tuples now compile to LLVM; in the runnable `tests/ui/pass` programs, 154 of 317 functions do.
- **Workspace Release builds use LLVM too (Week 94).** A workspace `--release` build used to fall back to Cranelift for every module. Each module now gets its own LLVM object; LLVM functions call other modules' functions and methods through the module ABI, and the warning names functions left to Cranelift as `module.function`. Records, enums, methods and lists of strings, floats and records now compile to LLVM as well; in the runnable `tests/ui/pass` programs, 221 of 322 functions do.
- **Function values, generic enums and C calls compile with LLVM (Week 95).** Release builds now compile functions that create or call function values, build generic enum variants, use lists of 8-, 16- and 32-bit integers, `f32` or `bool`, push to lists, call C functions with scalars and lists, and create, pass, poll and release callbacks with LLVM. Every module of the Elm acceptance example compiles with LLVM. The summary also reports `llvm-modules=i/m`, the modules LLVM compiled entirely. Functions that pass C structs by value or hold `ffi.Ptr` values still use Cranelift.
- **C structs by value and `ffi.Ptr` values compile with LLVM (Week 96).** Release builds now compile functions that pass C structs to C or get them back by value, and functions that hold `ffi.Ptr` values, with LLVM under the Windows x64, System V AMD64 and AArch64 calling conventions. Both backends now take the calling convention rules from one place, the new `avocet-abi` crate, so a struct crosses C the same way in Debug and Release builds. Functions that hold `ffi.View` or `ffi.PinGuard` values still use Cranelift.
- **Maps, pools and the rest of the language compile with LLVM (Week 97).** Release builds now compile maps, lists of lists, `std.arena` pools and `Id<T>` handles, writes to heap fields and list elements, struct invariants, methods of generic types and trait implementations, struct variants, and `ffi.View` and `ffi.PinGuard` values with LLVM. C structs passed by value no longer keep a function on Cranelift. In the runnable `tests/ui/pass` programs, 307 of 325 functions compile with LLVM; the other 18 use async functions, `str` iteration and splitting, or the `std.path`, `std.time`, `std.fs`, `std.env` and `std.io` modules.
- **Documentation is organized by purpose.** `docs/` now separates specifications, architecture, design, decisions, guides, reference, quality criteria and reports; start at [`docs/README.md`](docs/README.md). Former plans and weekly records are in [`docs/archive/`](docs/archive/README.md).
- **The compact language spec is `v0.4.15` (Week 98).** It describes the 0.1.1 function values, generic inference, `[native]` packages and C FFI additions.

### Fixed

- **Generic functions and methods of other modules and packages run (Week 85).** Calls such as `ui.text<Msg>("x")` passed `check` but failed to link in `run` and `build` (`LNK2001 ..._fn_text`) and failed in `test` (`unresolved cross-module call`). The defining module now compiles an instance for each set of type arguments its callers use, including the callers' own records and enums.
- **Methods with their own type parameters compile (Week 85).** `c.wrap("a")` for `fn wrap<T>(self, x: T) -> [T]` passed `check` but failed code generation (`unresolved method 'Counter.wrap'`).
- **Methods of generic impls compile for each receiver type (Week 85).** `Holder { value: 2.5 }.get()` for `impl<T> Holder<T>` failed Cranelift verification.
- **Defaults of other modules' functions, methods and fields can be omitted (Week 86).** `ui.text("a")` for `pub fn text(s: str, size: i64 = base_size())` failed `check` with `E4003`. The default now runs in the module that declares it, so it can use that module's private items, and it is evaluated on every call or construction.
- **Field defaults accept any expression (Week 86).** `items: [i64] = [1, 2]` passed `check` but failed native builds (`unsupported expression in contract clause`).
- **Editors accept omitted fields of another module's struct (Week 86).** The language server reported `E4009` for `ui.Panel {}` even when every omitted field had a default.
- **Function values take and return records, enums and other value types (Week 87).** Calling a `fn(State, Msg) -> State` value failed `check` with `E4017` and `run` with `indirect closure calls are not yet supported`. Parameters and returns can now be any value type except `u64`, and an indirect call follows the ownership rules of a direct call. Lambdas can also capture records, enums, tuples, optionals, results and lists of them.
- **Lists of payload enums, generic records and struct variants are released (Week 87).** `[Msg.Rename("r"), Msg.Inc]`, a `Holder<i64>` passed to a method and a `Shape.Rect { w: 1, h: 2 }` value leaked under `AVOCET_STRICT_ALLOC_AUDIT=1`, also when the types come from another module.
- **Workspace builds with lambdas link (Week 87).** A lambda or function value in a multi-module program failed to link in `build` and `run` (`LNK2001 ..._fn___closure$...`).
- **Calling a function value stored in a struct field works (Week 88).** `c.step(1)` for `step: fn(i64) -> i64` failed with `E4017` and `unresolved cross-module call 'value.__closure$step'`.
- **Enums with enum payloads run natively (Week 88).** `Wrap.One(Msg.Set(4))`, a `Node<Msg>` with `Button(str, M)` and a `Row([Node<M>])` tree leaked under `AVOCET_STRICT_ALLOC_AUDIT=1`.
- **A `T` value in a `T?` slot is wrapped in `Some` (Week 88).** `let o: str? = "o"`, `return "x"` from a `str?` function and similar code passed `check` but crashed when the value was read.
- **`E4017` names what native code does not support (Week 88).** The message shows the value type or operation, its location and the target instead of a generic sentence, and adds a review patch to AI-JSON. A `wasm32-wasip2` build reports each function value at its source span instead of `unsupported wasm32-wasip2 operations`.
- **An uninferred type parameter is named (Week 89).** `let n = text("x")` reported `found 'Node<M>'`; it is now `E4001` `Cannot infer type parameter 'M' of 'text' ...` with a patch that writes the type arguments. `Node.Text("x")`, `Node.Empty` and `Box { items: [] }` with nothing to bind the parameter passed `check` as `Node<<error>>` or `Box<T>` and leaked at run time; they report the same error.
- **Another module's generic functions accept the caller's implementations of their bound (Week 89).** Passing an `app.User` that implements `lib.Named` to `lib.first_name<T: Named>` failed `check` with `E4014`, and the instance did not link. It now runs in `test`, `run` and Debug and Release builds.
- **More values are released natively (Week 89).** Records with enum fields (`root: Node<Msg>`) or lists of enums or records, tuples with optional, enum or record elements (`(i64, str?)`, `(Node<Msg>, i64)`, `(User, i64)`), enums holding a list of another enum or a generic enum instance (`Wrap.One(Node<Msg>)`), and `p.pts[1].x` leaked under `AVOCET_STRICT_ALLOC_AUDIT=1` or failed to compile.
- **A list passed to a call whose result is returned stays on the heap (Week 89).** In `fn page() -> Node<Msg> { return column([]) }`, the empty list was promoted to the stack although `column` keeps it in the returned node, and reading the node crashed.
- **`use c` in a dependency package links (Week 90).** A C function called from a module other than the entry package failed to link in workspace `run` and `build` (`LNK2001 avocet_mod_..._fn_<name>`). Workspace `test` also applies `-l` and `-L` now.
- **`run` finds libraries in `-L` directories (Week 91).** A single-file `avocet run -L <dir>` did not add the directory to the program's library search path, so a program that needed a DLL from there exited with code 1 and no message.
- **Variadic and C++ functions are reported by `check` (Week 92).** Calling a variadic C function passed `check` and failed code generation; it is now `E4001`. A C++ declaration (in a `namespace` or `extern "C++"`, a template, or a reference parameter) was misread or called with the C ABI; it is now `E4001` naming the C++ construct. `avocet_query_symbol` reports both, and shows callback parameters as Avocet function types.
- **C function pointers with a calling convention are callbacks.** Parameters such as `int (CALLBACK *cb)(void *, int)` and `int (__stdcall *cb)(void *, int)`, common in Windows headers, accepted only `none`. They now take functions and lambdas like any other callback.
- **Release builds find LLVM in its default Windows location.** The official installer, also used by `winget install LLVM.LLVM`, does not add LLVM to `PATH`, so `--release` fell back to Cranelift. When `clang` is not on `PATH`, Avocet now also checks `%ProgramFiles%\LLVM\bin\clang.exe`.
- **Narrow record fields keep their values in Release builds (Week 96).** In a function compiled with LLVM, a record field of type `i8`–`i32`, `u8`–`u32` or `f32` was written at the width of the value stored in it, so a field set from a constant overwrote the next field and an `f32` field read back as garbage, and arithmetic on `u8` and `u32` fields could stop with a false integer overflow (`E3021`). Fields are now written at their own width and read by their signedness.
- **C struct values are released (Week 97).** Struct literals and structs returned by C were never freed, so every call left about 235 bytes behind (241 MB after a million calls); memory now stays flat in Debug and Release builds.
- **Record fields keep their neighbours (Week 97).** Storing a float literal in an `f32` field, or a compound assignment to an 8-, 16- or 32-bit field, could overwrite the next field.
- **Struct variants of another module's enum keep their fields (Week 97).** In a module that declared an enum of its own, `shape.Shape.LinearGradient { start: s, end: e, stops: xs }` was built without its field values by `run`, `test` and Debug builds, so reading them gave wrong values or crashed.
- **Removed pool values stay valid (Week 97).** Reading a value taken out of a `Pool` while setting a new record of the same type could read freed memory, and crashed on Linux.

## [0.1.0] - 2026-12-14

### Added

- **Strings and output (Week 76).** Add triple-quoted multiline literals, `str + str` concatenation, and `println(value)` for output followed by LF.
- **Binary transfers (Week 75).** Read and write `[u8]` files on native and WASI targets. Send binary bodies and custom headers with native HTTP. Parse URLs and look up MIME types on native and WASI targets.
- **Subprocess execution (Week 74).** `std.process.run` passes arguments and optional input bytes to a native child, captures both output streams with limits, and waits for cleanup after timeout or cancellation.
- **Script input (Week 73).** Preserve first-line shebangs and read UTF-8 from native or WASI standard input with `std.io.read_line()`.
- **Public example and demo target checks (Week 72).** Build and run documented examples and verify the loopback HTTP, NumPy and Vulkan demos against fixed results. Require LLVM Release and Wasmtime WIT execution for the portable computations.
- **`avocet spec` (Week 71).** Print the bundled compact specification offline. The output is identical to the MCP resource.
- **`std.par` and `std.tensor` (Week 66).** Add multidimensional CPU/CUDA tensors with broadcasting, vector and batched matrix multiplication, and CPU/CUDA DLPack interoperability. GPU kernels now support scalar comparisons, selection, numeric conversions, CUDA sum reductions, and resident-buffer reuse across consecutive dispatches. See [`std.tensor`](stdlib/std/tensor.md) and the [Week 66 milestone](docs/archive/legacy-milestones/weekly-milestones-week61-98.md).

### Changed

- `print(value)` now writes just the formatted value. Replace existing calls that expect a trailing newline with `println(value)`.
- `std.http.body(request)` now returns `Result<str, str>`. Use `?` or `match` for UTF-8 text and `std.http.body_bytes(request)` for the original bytes.

### Fixed

- Preserve existing MCP server entries in the VS Code and Cursor setup command. Leave malformed configuration files intact.
- Point native map-iteration errors at the loop and include review guidance for unsupported map iteration, mutable async parameters, and `u64` heap bodies under strict allocation auditing.

## [0.1.0-beta.4] - 2026-12-10

Release 7 (Weeks 49–60) closes the remediation sprints R1–R5 and MEM-8: compiled programs reclaim their heap values, updates follow mutable value semantics on every path, `task.scope` runs natively, `--release` links LLVM objects, and maps and closures are values. Gate results are in [`docs/reports/release-validation/v0.1.0-beta.4-release-validation.md`](docs/reports/release-validation/v0.1.0-beta.4-release-validation.md).

### Fixed

- **`Result.map`, `Result.map_err` and `T?.map` run.** They type-checked but failed in code generation (`unresolved method 'Result<i32, E>.map'`). They now expand to a `match` that applies a closure literal, a function name or a callable value to the payload.
- **String literals inside an interpolation.** `"{xs.join(",")}"` and `"{f("hi")}"` lex as one string, and `\"` inside `{...}` gets an `E1030` that points at the escaped quote instead of reporting an unclosed `{`.
- `p.len` on a `std.arena.Pool` runs like `xs.len`; `check` accepted it, but code generation reported an unknown field.
- `check` no longer reports `E4017` for a body that passes a `std.par.map`/`zip_map`/`reduce` kernel lambda and then uses the result (`p.fold(...)`), which `run` and `build` already compiled.
- Methods on a local named `value`, `task` or `py` (`"{value:>8}"`, `value.find(...)`) no longer fail with `unsupported native CFG callee 'value.__fmt'`.
- **More bodies are emitted natively with reference counting (MEM-8-1).** Before this change, the following forms sent a function to the tree translator, which never released its heap values:
  - field updates through a path (`o.inner.x = 5`, `xs[0].x = 7`, `o.inner.items[0] = 9`, `u.1[0] = 99`), which now copy each shared object on the path first;
  - string literals stored into a field or element (`a.name = "z"`, `rows[0][0] = "z"`);
  - `push` onto a list inside a record or list element (`o[0].items.push(1)`);
  - lists of lists (`[[i64]]`, `[[str]]`), released through the new `avocet_list_drop_lists`;
  - tuples that hold a list (`(i64, [i64])`);
  - enums with record or list payloads (`Shape.Circle(In)`, `Holder.Many([i64])`), as well as `Result` with such payloads;
  - walking an optional chain with `while`/`match` (`cur = m.next`);
  - FBIP reuse of a record with an optional self field (`Node { val, next: Some(a) }`), which releases the displaced `next`;
  - a method called on a pattern binding whose name another `match` arm also binds (`v.items.len()`).

  [`mvs_value_independence.avo`](tests/ui/pass/mvs_value_independence.avo) now passes `AVOCET_STRICT_ALLOC_AUDIT=1`, and so does [`remediation_r3_lang.avo`](tests/ui/pass/remediation_r3_lang.avo).
- **A pattern binding stays alive after its box is released.** The `dup`/`drop` pair elision removed the reference a binding such as `xs` in `Holder.Many(xs) => xs.len()` took to its payload. It did so even though `drop(h)` could free the box, and with it the payload, before `xs.len()` ran. A pair is now kept when the value the binding was loaded from (a variant payload, a field or an element) is dropped or overwritten in between.
- **Records, enums, constants and methods of another module compile** (`geo.Acc.hits` was `unknown field` in code generation). An imported enum variant no longer resolves to a local enum with the same index, and a dotted module path (`geometry.temp`) is no longer split at its first dot.
- **A test that does not compile fails alone.** An error inside a `test` block, or a construct code generation does not support there, fails that test with its diagnostic; the other tests still run. An error outside every test still stops the run.
- `Avocet.lock` records a path dependency outside the workspace root relative to it (`path:../shared`) instead of as an absolute path.
- MCP `avocet_query_symbol` accepts `c::header.h::symbol` and `py::module::symbol`.
- **Sized integer overflow traps (`E3021`, `integer_overflow`).** `+ - * /`, negation and compound assignment on `i8`–`i32`/`u8`–`u32`, and conversions to them (`u8(n)`), raise `E3021` when the result does not fit the type, instead of keeping a 64-bit result (`let b: u8 = 250 + x` could hold 260). JIT, AOT and `--release` executables (exit code 101) report the operation.
- **Generic enums** work: `Maybe.Just(5)` is `Maybe<i64>`, a unit variant takes its type arguments from the expected type, and patterns substitute the payload types, also for an enum from another module. Native code matches and constructs generic enum instances.
- Tuple element assignment (`t.0 = v`, `t.1 += 1`) compiles on every path with copy-on-write, instead of failing in the JIT with an internal error.
- `E4012` lists missing cases down to nested patterns (`Some(Ev.Key(_))` instead of `Some(_)`), and a `match` whose nested patterns cover every case is no longer reported.
- **Mutable value semantics under in-place updates.** Assignment shares one object, but field and element assignments, `push` and pool updates wrote into the shared object. So `let b = a; a.x = 2` changed `b.x`, and `a.next = Some(a)` built a pointer cycle that reference counting could never reclaim. An update now copies each shared record, tuple, list or pool on its path first (copy-on-write: MIR `make_unique`, and the runtime `avocet_cow_record`/`avocet_cow_list`/`avocet_cow_pool`). A unique value is still updated in place. The fix covers every execution path: JIT, AOT, `--release` and WebAssembly. Supporting changes:
  - The `dup`/`drop` pair elision no longer cancels a pair across `push` on an alias.
  - Escape analysis keeps updated-and-shared values, and records that take heap fields, on the heap. No existing stack promotion is lost.
  - Native code assigns heap fields of a record and releases the displaced value.
  - WebAssembly's non-atomic `rc_inc`/`rc_dec` now count real objects: they compared the pointer with `i32.le_u` instead of `i32.ge_u`.
- Native `for` binds destructured patterns and iterates Unicode string characters. Native division and remainder report `E3020` for a zero divisor, and struct construction and direct field assignment report `E3014` on invariant failure.
- Native `check` reports `E4017` for unsupported executable constructs and `E4018` for `await` outside async code. Core WebAssembly builds fail on unsupported operations.
- `fmt` preserves comments. CPU scale-add and affine maps round each operation separately, consistent with their GPU counterparts.
- A string escape other than `\n \r \t \0 \" \' \\ \{ \}` is `E1005` (`lexical_error`) instead of being kept as literal text, and `\u{...}` is no longer read as interpolation.
- `-9223372036854775808` builds: a `-` directly before an integer literal is part of the literal. An integer literal outside its type's range is `E4001` in `check` instead of a code generation failure; `u64` literals up to `u64::MAX` compile.
- `use helper` in a single-file build is `E4002` at the `use`, explaining that a module is a package, instead of an undefined symbol (and `E4017`) at each use of the alias.

### Added

- **Maps, function values and closures (Week 59, LANG-9 stage 2)**:
  - Native code for map literals `{K: V}` with `i64`, `bool` and `str` keys, `m[key]` (traps on a missing key), `m.len`, and copy-on-write entry assignment.
  - Functions and closures can be stored, passed and returned. A closure captures a snapshot of each immutable binding when it is created. An escaping closure cannot capture a `mut` binding (`E4017`), so ownership stays acyclic.
  - C callbacks (FFI-2): a C parameter `int64_t (*)(void *, int64_t)` with a `void *` context accepts a `fn(i64) -> i64` value. Captured strings and lists stay pinned during the synchronous call.
  - `py.Object` and `PyError` handles are released by Perceus (FFI-4). The last release calls `Py_DecRef` with the GIL held, instead of keeping the object until the process exits.
  - The map and function-value examples moved from `docs/examples/check-only/` to runnable recipes.
- **Structured concurrency runs natively (Weeks 55–56, CONC-1–4)**:
  - A bounded worker pool schedules tasks through the C ABI `avocet_task_spawn`/`avocet_task_await`/`avocet_task_join`. Scalar `async fn` bodies compile to resumable poll frames in the JIT and AOT.
  - `task.scope`, `spawn` and `timeout` run their inline closures. Cancellation runs `defer` blocks in LIFO order. Worker results and traps cross the join boundary.
  - `std.fs.read_text_async` and `std.fs.write_text_async` run blocking file I/O on the task pool.
  - A compiled `.avo` spawn stress program that shares atomic-RC values runs under ThreadSanitizer in CI.
  - `docs/examples/recipes/task-scope.avo` runs and prints `42`.
- **`--release` links LLVM objects (Week 57, REL-1)**: supported host programs compile through LLVM IR with `clang -O3` or `llc -O3`, lowering `print`, list operations and copy-on-write to runtime calls. When the tools are missing or the program is outside the supported subset, the build warns and falls back to Cranelift. MLIR is emitted as text and verified by the built-in verifier and an external `mlir-opt`. The unused `mlir-sys` bridge was removed (REL-3, DOC-9).
- **Strict allocation audit across the UI suite (Week 54, MEM-8)**: `AVOCET_STRICT_ALLOC_AUDIT=1` `check` reports `W4019` for heap-using bodies left on the tree emitter, and `E4017` where such a body has a `u64` binding. The CLI regression suite runs every runnable `tests/ui/pass` fixture in strict mode. Fixtures that are intentionally check-only are listed explicitly.
- **Sibling modules in a single-file build**: `use geo.shapes as sh` names `geo/shapes.avo` under the directory of the file being built, for `check`, `test`, `build`, `run` and MCP `avocet_run_tests`. A `use` that names no file is `E4002`, naming the path it looked for.
- **`let` patterns**: `let (a, (b, _)) = pair` destructures tuples, nested and with `mut`. A pattern that may not match (`Some(v)`, a variant, a literal) is `E4012`.
- **Explicit type arguments on struct literals**: `Box<str> { value: "a" }`. A wrong number of type arguments is `E4003`. `grammar-ebnf.md` now defines `StructLit` and tuple patterns.
- **String escapes `\xHH` (ASCII) and `\u{...}`** in string literals; `fmt` prints other control characters as `\u{...}`.
- **`std.env`, `std.io`, `std.process`**: `env.args()` (UTF-8, from the UTF-16 command line on Windows), `env.var(name)`, `io.eprint`/`io.eprintln` to standard error, and `process.exit(code)`, which a body may end with instead of `return`. `avocet run FILE -- ARGS` passes the arguments on.
- **`std.fs.write_new` and `std.fs.rename_new`**: create or move a file without replacing an existing target (`AlreadyExists:`).
- **`std.core`, `std.collections`, `std.arena` (Week 49: `avocet-hir`, `avocet-diag`, `avocet-codegen-cranelift`, `runtime/avocet-rt`, `stdlib`)**:
  - Typed built-in method tables in HIR (`crates/avocet-hir/src/lower/core_methods.rs`):
    - `str`: `find`, `trim`/`trim_start`/`trim_end`, `to_upper`/`to_lower`, `replace`, `repeat`, `split`, `lines`, `chars`, `slice`, `compare`, `parse_int`/`parse_float`, `pad_left`/`pad_right`, and `<`/`<=`/`>`/`>=` on strings.
    - Numbers: `to_str`, `abs`, `min`, `max`, `clamp`, and `to_fixed` on floats.
    - `[T]`: `get`, `first`, `last`, `contains`, `index_of`, `slice`, `concat`, `reversed`, `sorted`, a stable `sort_by`, `sum`, `min`/`max`, `join`, `map`, `filter`, `any`, `all`, `count`, `find`, and `fold`.
  - Higher-order methods are expanded into loops in HIR, with the closure body inlined, so they need no closure values at run time and work on every backend. `sort_by` is a bottom-up merge sort.
  - The remaining methods call one runtime table, `avocet_rt::CORE_FNS`, which the JIT registers, the AOT objects import, and `force_link` keeps.
  - Format specs in interpolation, `{x:[[fill]align][+][0][width][.precision][x|X|b|o|e]}`, are checked per type in HIR and run by `avocet_fmt_*`.
  - New diagnostics:
    - `E4015` (`closure_control_flow`): `return` or `?` inside an inlined closure.
    - `E4016` (`invalid_format_spec`).
    - Unknown built-in methods give `E4008`, with a `safe_auto_apply` rename patch for common foreign names (`length` → `len`, `to_uppercase` → `to_upper`) and a hint listing near matches otherwise.
  - `std.arena.Pool<T>`/`Id<T>` now compile on the Cranelift JIT and AOT:
    - `Pool.new`, `Pool.with_capacity`, `insert`, `get`, `set`, `remove`, `contains`, `len`, `is_empty`, `clear`, and `id.index`/`id.generation` call the native generational arena.
    - `Id<T>` is a packed 64-bit value whose generations start at 1, so `Id<T>?` is niche-encoded with no box.
    - `stdlib/std/arena.avo` gains the same API, with free-list slot reuse, as reference semantics.
  - Generic inference: unbound generic parameters no longer leak into argument hints, so `my_map(xs, |x| x * k)` infers `U`.
  - Tests and examples:
    - `tests/ui/pass/std_core_collections.avo` (7 tests) and `tests/ui/pass/std_arena_graph.avo` (cyclic graph BFS, tree with parent links, doubly-linked list, generation reuse) run on the JIT.
    - `tests/ui/fail_hir/err_std_core_methods.avo` covers the new diagnostics as a snapshot.
    - `crates/avocet-cli/tests/std_core_arena_e2e.rs` checks Debug and `--release` binary output.
    - New recipes `docs/examples/recipes/09-text-report.avo` and `10-arena-cycle.avo`; the latter replaces the check-only arena example.
  - Cache-locality benchmark ([`docs/reports/benchmarks/week49-arena-cache-locality.md`](docs/reports/benchmarks/week49-arena-cache-locality.md)), measured on 2M nodes against `Box`-linked nodes:
    - Walking arena handles in insertion order is 2.6× faster, and a slot sweep is 4.0× faster.
    - Randomly ordered links cost the same either way.
    - The `arena_graph.avo` grid BFS benchmark runs natively.
  - Spec bumped to `0.4.8` with a core library section (EN/KO).
- **`std.fs`, `std.path`, `std.time` (Week 50: `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`, `avocet-codegen-mlir`, `runtime/avocet-rt`)**:
  - HIR types the three modules (`crates/avocet-hir/src/lower/std_sys.rs`). Calls are written `std.fs.read_text(p)` or, after `use std.fs`, `fs.read_text(p)`. An unknown function gives `E4002` with the closest name as a hint, and an unknown `Duration`/`Instant` method gives `E4008`.
  - `std.fs` (synchronous): `read_text`, `read_lines`, `write_text`, `append_text`, `exists`, `is_file`, `is_dir`, `create_dir` (with parents), `list_dir` (sorted), `file_size`, `modified_ms`, `copy`, `rename`, `remove_file`, `remove_dir`, `remove_dir_all`, `temp_dir`, `current_dir`.
    - Fallible calls return `Result<T, str>`.
    - The error text starts with a platform-independent kind (`NotFound`, `PermissionDenied`, `AlreadyExists`, `DirectoryNotEmpty`, ...) followed by `:`, then the path and the OS message.
  - `std.path` is lexical and uses `/` on every OS; Windows also accepts `\` and `C:/` roots. Functions: `join`, `parent`, `file_name`, `stem`, `extension`, `with_extension`, `is_absolute`, `normalize`, `components`, `to_native`, `separator`.
  - `std.time`:
    - `Duration` (signed nanoseconds) and `Instant` (monotonic nanoseconds) are RC-free 64-bit scalars.
    - Functions: `now`, `unix_ms`, `sleep`, and the constructors `sec`/`ms`/`us`/`ns`/`secs_f64`.
    - `Duration` supports `+`, `-`, `==` and ordering, plus `as_*`, `mul`, `div` and `abs`; `"{d}"` renders as `1.5s`. `Instant` supports `elapsed`, `since` and `plus`.
    - Conversions are inline integer instructions; only the clock, `sleep` and formatting call the runtime.
  - The runtime is `avocet_rt::sys`, registered in `CORE_FNS` and therefore available to the JIT and AOT alike.
  - Tests and examples:
    - `tests/ui/pass/std_fs_path_time.avo` (5 tests).
    - `tests/ui/fail_hir/err_std_fs_time.avo` (snapshot).
    - `crates/avocet-cli/tests/std_fs_time_e2e.rs`, which checks that Debug and `--release` produce the same output and that WASI builds are rejected. CI runs all of these on Linux, macOS and Windows.
    - Recipe `docs/examples/recipes/11-file-report.avo`.
  - Spec bumped to `0.4.9` (EN/KO); the MCP symbol index lists the new API.

### Fixed

- `==`/`!=` on boxed optionals (`T?` other than `ffi.Ptr`/`Id`) compared box addresses, so `Some(7) == Some(7)` was false. It now compares payloads: strings by content, floats numerically.
- Functions with Perceus reuse sites took the native FBIP CFG path even when it could not translate them (list literals, calls, comparisons), and the build failed with `unsupported FBIP CFG rvalue`. They now fall back to the general translator.
- `==`/`!=` on `Result` and list values compared addresses: `fs.write_text(p, t) == Ok(())` and `xs == [1, 2]` were always false. Equality is now structural for optionals, results and lists (recursively; list elements through `avocet_list_eq`).
- `()` was compiled as a fresh heap allocation, so two unit values never compared equal. It is now the constant `0`, like the result of a unit-returning call.
- `wasm32-wasip2` builds turned calls the WebAssembly emitter cannot implement into `0`. Builds that use `std.fs`, `std.path` or `std.time` now fail with an error naming the first use.
- Generic records count references with their specialized field types and check their invariants. Contracted functions and public methods of another module take over the last reference to an owned argument or receiver instead of copying it (MEM-6). The workspace memory probe runs under ASAN with every module linked (CI-6).

### Changed

- A list binding that is uniquely owned on every incoming path skips the repeated copy-on-write check inside loops (REL-5).
- MLIR bounds-check elimination follows checked indices through `while` joins, loop edges and length-preserving list copies: `sort_bench` drops 6 of 15 checks (REL-4). CPU, CoW and SIMD remeasurements are in [`docs/reports/benchmarks/week58-cpu-and-simd-performance.md`](docs/reports/benchmarks/week58-cpu-and-simd-performance.md).
- The compact spec is `0.4.10` (EN/KO) with `phase4a_release: v0.1.0-beta.4`, covering closure values, maps, C callbacks and `py.Object` ownership.

### Known limitations

- Seven `tests/ui/pass` fixtures still type-check but report `E4017` instead of running natively: async frames holding non-word-sized values or mutable parameters, task/map/callable values with unsupported types or operations, and non-local mutable arguments. They are listed in `crates/avocet-cli/tests/remediation_r1_e2e.rs`, together with four frontend fixtures that intentionally report `E2041` or `E4001`. `structural_eq_conditions.avo` runs without the strict audit because it exercises the tree emitter.
- Map iteration is not generated natively. Map values and closure environments hold word-sized scalars, strings, scalar and string lists, maps, callables and Python handles.
- C accepts callbacks of the shape `int64_t (*)(void *, int64_t)` only, called synchronously on the calling thread. C must not retain the callback or its context.
- The Python FFI passes positional arguments only and cannot call methods on a `py.Object`; use module functions or `py.eval`.
- `--release` uses LLVM for supported single-module host programs and falls back to Cranelift otherwise. Three CPU benchmarks miss the 90%-of-C target (`sort_bench` 40.8%, `tree_update` 76.2%, `parser_scan` 28.4%). The [milestone schedule](docs/archive/legacy-milestones/weekly-milestones-week61-98.md#보완-항목-배치표) tracks REL-2 tuning.
- WebAssembly supports scalar function exports of core modules. WASI imports, the heap runtime and Component Model exports are scheduled for Weeks 61–62; `std.fs`, `std.path` and `std.time` are rejected on `wasm32-wasip2`.
- `str.slice` takes byte offsets; use `chars()` for character positions.
- The CI ASAN job excludes the Cranelift `aot_build_tests` and `ui_jit_tests`. AOT tests link a runtime built with the sanitizer through plain rustc, and cranelift-jit 0.116 overflows X86PCRel4 relocations under ASAN. Upgrading Cranelift or fixing JIT memory placement is scheduled for Week 70 (CI-7). Leaks that CPython itself (`libpython`) holds are suppressed in LSAN.

## [0.1.0-beta.3] - 2026-12-08

### Added

- **FFI Memory Pinning & Safety Diagnostics (Week 41: `avocet-ffi`, `avocet-parser`, `avocet-hir`, `avocet-mir`, `avocet-diag`, `runtime/avocet-rt`)**:
  - New `avocet-ffi` crate: a C header prototype scanner that needs no libclang (`use c "x.h" [as a]`, resolved via the source dir, the include dirs, or `AVOCET_C_INCLUDE_PATH`), plus a C resource creator/releaser classifier.
  - Parser support for `use c|py "src" [as alias]`, `ffi { ... }` call blocks, the `ffi.` builtin namespace in types and expressions, and diverging `return` in expression position (`x ?? return none`).
  - HIR type projection: a C `T*` return becomes `ffi.Ptr<T>?`. Builtins: `ffi.addr_of`, `ffi.c_str_view`, `ffi.pin`, `ffi.is_null`; methods `str.as_c_str()`, `View.to_owned()`/`len()`, `PinGuard.release()`. Foreign C calls get arity and pointer checks.
  - RFC-0004 pinning rules 1–4:
    - New MIR `ffi_pin`/`ffi_unpin` instructions bracket each foreign call. Perceus places any `drop` after the unpin, and escape analysis keeps pinned places on the heap.
    - The runtime pin table in `avocet-rt::pin` supports nested scope pins. It parks frees of pinned objects and buffers until the final unpin, applies CoW to re-entrant `list.set`/`push` on a pinned list, and provides the `PinGuard` acquire/release C ABI.
  - New diagnostics, each with an AI-JSON patch:
    - `E6010` (`ffi.View` escape) → `.to_owned()`.
    - `E6022` (unchecked C null) → `?? return …`, with a fallback picked from the return type.
    - `W6030` (missing `defer` release) → `defer ffi { lib.close(h) }` / `defer guard.release()`.
  - Snapshot suite `tests/ui/fail_ffi/` + `tests/ui/pass/ffi_sqlite_pinning.avo` (`crates/avocet-mir/tests/ffi_safety_tests.rs`), including a self-healing loop check.
- **Wrapper-free C FFI: `use c` header import & native calls (Week 42: `avocet-ffi`, `avocet-hir`, `avocet-codegen-cranelift`, `avocet-mcp`, `avocet-cli`, `runtime/avocet-rt`)**:
  - Header projector:
    - `typedef` chains, integer `#define` / enumerator constants (a small constant-expression evaluator), and `c_layout` struct layouts with C ABI offsets.
    - Target data models: `CTarget` LP64 / LLP64 / ILP32, so `long` and `size_t` follow the target, not the host.
    - Verified against the 14k-line Windows SDK `winsqlite3.h`.
  - HIR:
    - `alias.MACRO` folds to an integer literal.
    - `p.field` reads a scalar or pointer field through `ffi.Ptr<S>`; opaque or unknown fields give `E4008`, and unknown constants give `E4002`.
    - `none` passes C `NULL`.
    - Every called prototype and the default library (`sqlite3.h` → `sqlite3`) are recorded on the import.
  - Cranelift JIT and AOT:
    - C ABI imports with integer narrowing and extension.
    - `ffi.Ptr<T>?` is a nullable raw pointer (0 = `none`), so `ffi.addr_of` works as an out-parameter.
    - `s.as_c_str()` costs nothing: heap strings and static literals are now NUL-terminated.
    - The string behind each `.as_c_str()` argument is scope-pinned (`avocet_pin_enter`/`exit`).
    - Builtins: `ffi.c_str_view`, `View.to_owned`/`len`, `ffi.pin` / `PinGuard.release`, `ffi.is_null`, and struct field loads.
  - Linking: the JIT loads libraries with `libloading`; AOT passes `-l` / `-L` to `rustc` / `cc`. New global CLI flags `-I/--include-dir`, `-l/--link`, `-L/--lib-dir`.
  - MCP `avocet_query_symbol("c:sqlite3.h:sqlite3_open")` returns the C prototype, the projected Avocet signature, nullability, the paired release, and a usage example. Unknown symbols return suggestions.
  - Example `docs/examples/ffi/sqlite_query.avo` (version + table create/insert/select through `prepare_v2`/`step`/`column_*`). It runs under `avocet test` (JIT), `avocet run`, and `avocet run --release` against the system `winsqlite3` with no wrapper. Tests: `crates/avocet-codegen-cranelift/tests/ffi_c_tests.rs` and `tests/ui/pass/jit_ffi_libc.avo`.
  - Spec bumped to `0.4.2`. The Week 41 bump to `0.4.1` had not been applied.
- **Python FFI: `use py` & PEP 3118 zero-copy buffers (Week 43: `avocet-ffi`, `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`, `avocet-mcp`, `runtime/avocet-rt`)**:
  - `.pyi` stub projector (`avocet_ffi::pystub`):
    - Reads top-level `def` / `async def` (including `@overload` sets, PEP 695 generics, `/` and `*` markers, `*args` / `**kwargs`, defaults), annotated constants, and classes, including those nested in `if sys.version_info` blocks.
    - Follows re-exports and star imports across stub files lazily, as NumPy's `__init__.pyi` requires, and resolves submodules (`np.linalg.norm`).
    - Search order: the source directory, `-I` dirs, `AVOCET_PY_STUB_PATH`, then the host interpreter's `sys.path` (`AVOCET_PYTHON`, else `python3` / `python`).
  - HIR:
    - Python calls and module attribute reads (`math.pi?`) are typed `Result<T, PyError>`.
    - `T` comes from the stub (`float` → `f64`, `int` → `i64`, `bool`, `str`, `None` → `()`, `list[float]` → `[f64]`, NumPy scalar aliases). When the overloads disagree or the stub is missing, the context picks `T` (`let mean: f32 = np.mean(arr)?`); otherwise it is `py.Object`.
    - Diagnostics: `E4002` for names missing from the stub, `E4003` for positional arity, and `E4001` for argument types or values that cannot be converted to Python.
    - Built-ins: `py.as_buffer`, `py.eval`, `py.available`, `py.free_threaded`, `py.version`. New types `py.Object` (methods `attr`, `to_f64` / `to_f32` / `to_i64` / `to_bool` / `to_str`, `to_f64_list` / `to_i64_list`, `len`) and `PyError` (`type_name`, `message`).
  - MIR: `py.Object` / `PyError` are not Perceus-managed. `W6030` resource pairing is limited to C imports, since Python objects are garbage-collected.
  - Runtime (`avocet-rt::python`):
    - CPython is loaded at run time with `LoadLibraryExW` / `dlopen(RTLD_GLOBAL)`, using `AVOCET_PYTHON_LIB` or an interpreter probe that also adds virtual-env `sys.path` entries. Nothing links against Python.
    - Automatic GIL scope (`PyGILState_Ensure` / `Release`) on every entry point, `PyObject_Vectorcall` on 3.12+ (`PyObject_Call` otherwise), and free-threaded 3.13+ detection.
    - Python exceptions become `PyError` values.
    - PEP 3118 exporter `avocet.Buffer` (`bf_getbuffer` / `bf_releasebuffer`) exposes the list's own slots read-only: contiguous for 64-bit elements, 8-byte stride for narrower ones. The list is pinned while a Python view is open (RFC-0004 rules 1 and 2), and `py.as_buffer` hands Python a `memoryview`.
  - Cranelift JIT and AOT: arguments are converted per static type (`avocet_py_arg`), called through `avocet_py_call`, and the `Result` box is built by the runtime. No library loading or linking is needed for Python.
  - MCP `avocet_query_symbol("py:numpy:mean")` (also `py:math.sqrt`, `py:numpy:linalg.norm`, `py:numpy`) returns the stub overloads, the projected Avocet signature, and a usage example. Unknown names return suggestions.
  - Example `docs/examples/ffi/numpy_normalize.avo` (`normalize_with_python`, `np.shares_memory` aliasing check, NumPy `ValueError` → `PyError`). It runs under `avocet test`, `avocet run`, and `avocet run --release` against NumPy 2.5 / CPython 3.12. Tests:
    - `crates/avocet-codegen-cranelift/tests/ffi_py_tests.rs`, including a check that `ndarray.ctypes.data` equals the Avocet list's data pointer.
    - `tests/ui/pass/jit_ffi_python.avo` with the `tests/ui/include/math.pyi` stub.
    - Runtime unit tests for conversions, exceptions, and buffers.
  - Spec bumped to `0.4.3`.
- **GPU kernel outlining & device-safe subset (Week 44: `avocet-mir`, `avocet-diag`, `avocet-codegen-mlir`, `avocet-cli`)**:
  - New `E5010` (`dynamic_rc_in_kernel`) MIR pass checks every closure passed to `std.par.map` / `zip_map` / `reduce`. A kernel may use numeric list elements, captured scalars, and scalar arithmetic. It rejects:
    - string literals and interpolation;
    - list, map, struct, tuple, closure, and `Some` / `Ok` / `Err` construction;
    - captured heap values;
    - `print`, C or Python calls, closure calls, and nested `std.par` launches;
    - non-numeric element types.

    User functions called from a kernel are checked transitively, with a secondary span at the offending construct.
  - `E5010` patches: a scalar read through a captured heap value (`g.scale`, `xs.len`) gets a `safe_auto_apply` patch that hoists it into a `let` before the statement. Other cases get a hint-only patch.
  - MLIR kernel outlining (`outline_gpu_kernels`) moves each device-safe `avocet.par_map` into `gpu.module @avocet_kernels`:
    - Each becomes a `gpu.func ... kernel` with one thread per element, guarded by `gid < n`, using `memref` loads and stores and `gpu.known_block_size` 256.
    - The host op becomes `avocet.gpu.launch`, and the dead `avocet.closure` and its `avocet.drop` are removed.
    - A dialect-level `E5010` check rejects Perceus ops left in a kernel body.
    - Kernels with constructs that have no GPU lowering yet (`if`, casts, calls) and reductions stay on the CPU path, and the reason is reported.
  - Two device backends generated from the same outlined kernel:
    - NVIDIA: NVVM LLVM IR (`nvptx64-nvidia-cuda`, `ptx_kernel`) and directly emitted PTX 7.0 / `sm_52`. Optional `llc` (NVVM → PTX) and `ptxas` (PTX → CUBIN) hooks.
    - Cross-vendor: SPIR-V 1.3 `GLCompute` binaries for Vulkan and WebGPU. Inputs and outputs are storage buffers in descriptor set 0, and `n` and the captures go in push constants. The `Int64` / `Float64` capabilities are added on demand. A structural validator is included.
    - Metal Shading Language source. `f64` kernels are reported as having no Metal source.
  - Floating-point arithmetic cannot be fused into FMA (PTX `.rn`, SPIR-V `NoContraction`), so device results stay bit-identical to the CPU path.
  - CLI: `avocet emit-mlir --gpu`, `--emit-ptx`, `--emit-nvvm`, `--emit-spirv`, and `--emit-msl`. Outlined kernels and CPU fallbacks are reported on stderr.
  - Fix: `avocet.field_get` now carries the struct field's real type. It was always `i64`, which mistyped every scalar read from a struct in MLIR.
  - Example `docs/examples/gpu/scale_add.avo` produces PTX, SPIR-V, and MSL from one source. Tests:
    - `crates/avocet-mir/tests/kernel_safety_tests.rs`: the `E5010` AI-JSON snapshot of `tests/ui/fail_gpu/err_kernel_dynamic_rc.avo`, and a self-healing loop over the hoist patches.
    - `crates/avocet-codegen-mlir/tests/gpu_kernel_tests.rs`: MLIR, PTX, NVVM, and MSL snapshots, and naga validation of every SPIR-V kernel.
    - When an NVIDIA driver is present, the CUDA driver JIT-compiles the PTX and runs four kernels (f32, f64, i32, hoisted struct captures) at a size that is not a multiple of the block size. The results are compared bit-for-bit with the CPU.
  - Spec bumped to `0.4.4`.
- **Native fat binary and HAL driver probing (Week 45)**
  - `avocet build --fat` embeds a versioned manifest with kernel ABI and cost metadata plus PTX, per-kernel SPIR-V, and available MSL in native sections. The same option works with `--emit-obj`.
  - `avocet-hal` discovers CUDA, Metal, and Vulkan devices through runtime driver loading. It provides a C ABI backend table with eight operations and a CPU implementation.
  - The standalone host program runs its existing CPU path. The CLI tests inspect ELF, COFF, and Mach-O objects and run the linked fat binary with CPU and unavailable-driver selections.
  - SIMD bufferization updates bounds-check operand types alongside the buffers, so `scale_add` also builds with `--release --fat`.
  - Workspace AOT compilation uses the same CPU lowering for `std.par` intrinsics as single-file builds.
  - Spec bumped to `0.4.5`.
- **HAL buffer residency and GPU dispatch (Week 46)**
  - Fat binaries route eligible element-wise kernels to CUDA, Vulkan, or Metal using the discrete and unified memory thresholds. AOT entry points preserve CPU SIMD fallback, including non-contracting scale-add arithmetic for outlined kernels.
  - Runtime buffers track host, device, synced, and unified residency. Dispatch pools power-of-two allocations and can reuse an unpinned, uniquely owned first input's device allocation for equal-type output.
  - `avocet run --fat` builds and runs a fat binary. `--strict-gpu` enables GPU dispatch and reports failure with exit code `102`.
  - Spec bumped to `0.4.6`.
- **DLPack and HAL profiling (Week 47)**
  - `py.to_dlpack`, `py.from_dlpack`, and `py.dlpack_to_list` provide managed CUDA and CPU tensor exchange. Python providers preserve the original pointer and DLPack deleter, with an explicit host readback.
  - `AVOCET_HAL_TRACE=1` emits JSON lines to stderr. MCP `avocet_profile_hal` aggregates transfer and fallback statistics and reports correlated readback/re-upload as `W5011` with a reviewable patch hint.
  - Spec bumped to `0.4.7`.
- **Release stabilization (Week 48)**
  - Native archives now include the matching AOT runtime. Windows archives also carry the runtime's Rust dependency libraries and compiler version.
  - The release gate checks FFI and Fat Binary regressions and executes the extracted native archive outside the checkout. See the [Phase 3B verification report](docs/reports/release-validation/v0.1.0-beta.3-release-validation.md).
  - New integrated gate `crates/avocet-cli/tests/beta3_release_qa_e2e.rs` drives the `avocet` binary and its stdio MCP server:
    - `sqlite_query`, `numpy_normalize` and `torch_dlpack` under `avocet test`, `avocet run` and `avocet run --release`, with matching Debug and Release output.
    - A Fat Binary CPU-fallback trace fed to `avocet_profile_hal`, and `--strict-gpu` exit code `102`.
    - All 20 `E6010` / `E6022` / `W6030` / `E5010` fixture diagnostics carry a patch, and the MCP `avocet_check` → `avocet_apply_patch` loop applies all 9 safe patches.
    - Compact spec sync between the repository, the Korean translation and `avocet://spec/compact`.
  - The release workflow runs the new gate. Python and SQLite checks print `skipping:` when the host lacks them.

### Fixed

- **Flaky MCP slice latency check (`avocet-mcp`)**: `large_project_10k_lines_query_and_slice_under_10ms` took one Debug-build timing sample and failed under parallel test load (17.7 ms against a 10 ms limit; about 3.5 ms alone). It now takes the median of five incremental edits.

### Known limitations

- The Cranelift JIT inline fast paths for `list.set`/`push` do not consult the pin table yet. Rule 2 CoW is enforced in the runtime primitives (`avocet_list_set` / `avocet_list_push`) and in `avocet_drop_reuse`.
- C FFI codegen does not yet support variadic C functions, structs passed by value, or passing Avocet lists (`[u8]`) to C pointers. Lists store boxed 8-byte elements, so a zero-copy byte view needs a typed buffer (PEP 3118 exports to Python landed in Week 43; C pointers still cannot borrow list memory). Embedded array and struct fields are not readable through `p.field`.
- Header projection uses the built-in scanner rather than `libclang`: no libclang is available in this environment to build or test against. Conditional compilation is not evaluated, and function-like macros are ignored.
- The Python FFI passes positional arguments only (no keyword arguments) and cannot yet call methods on a `py.Object` (`arr.reshape(...)`). Use module functions or `py.eval`. `py.Object` / `PyError` handles are not released by Perceus, because the tree-MIR code generator emits no drops yet, so they live until process exit. Lists passed by value are copied into Python lists; use `py.as_buffer` to share them.
- GPU outlining covers element-wise `std.par.map` / `zip_map` over `i32` / `i64` / `f32` / `f64`, with arithmetic, negation, literals, and captured scalars.
  - Reductions, branching kernels, casts, and calls to scalar helpers still run on the CPU SIMD path.
  - Producer-consumer fusion is applied to the CPU `linalg` path only; each GPU kernel is outlined separately.
  - Native lists are materialized on the host after each GPU call. Integer division, remainder, and 32-bit integer outputs use CPU lowering to preserve existing integer behavior.
  - Verification on this machine:
    - SPIR-V: naga validation and execution on a Vulkan driver.
    - MSL: not compiled, since no Metal compiler is available here.
    - CUBIN: not produced, since `ptxas` is not installed.
  - Integer division by zero inside a GPU kernel is undefined on the device, whereas it traps on the CPU.

## [0.1.0-beta.2] - 2026-12-08

Phase 3A (Weeks 33–40) added MCP/LSP tooling, the editor extension, deterministic automatic-patch and guardrail measurements, handwritten SIMD runtime kernels, experimental MLIR vector IR, scalar core WebAssembly exports with WIT generation, and native cross-object compilation.

### Added

- **Full MCP Spec, Guardrails & Streamable HTTP (Weeks 33–34 — `avocet-mcp`, `avocet-hir`, `avocet-diag`)**:
  - Added `avocet_query_symbol` (signatures, contracts, invariants, call-site usages) and BFS token-budgeted `avocet_slice_context` backed by `salsa` incremental queries (`< 1 ms` Release response on 10k-line projects).
  - Added `avocet://project/api-index` and `avocet://diagnostics/live` MCP resources, `W9001` contract-weakening detection (`requires`/`ensures`/`invariant` guardrails), repeat-error `escalation_recommended: true`, and zero-dependency Streamable HTTP transport (`avocet mcp --transport http --bind`).
- **Built-in Language Server & VS Code/Cursor Extension (Weeks 35–36 — `avocet-lsp`, `tools/vscode-avocet/`, `tests/benchmarks/`)**:
  - Activated `avocet-lsp` (`avocet lsp`) sharing `avocet-mcp`'s `salsa` database for live diagnostics, hover, go-to-definition, completion, AI-JSON Quick Fix code actions, inline `test` CodeLens (`avocet.runTest` via Cranelift JIT), document symbols, and `avocet fmt` formatting.
  - Added zero-dependency VS Code / Cursor extension (`tools/vscode-avocet/`) with TextMate grammar, snippets, automatic `avocet lsp` & `avocet mcp` wiring, and OPC `.vsix` preview packager (`package-vsix.mjs`).
  - Published the [30-task deterministic automatic-patch and guardrail benchmark](docs/reports/benchmarks/week36-ai-json-automatic-patches.md). **29/30 (96.7%)** passed using compiler patches and fixed fixtures with a two-iteration cap and zero LLM calls.
- **MLIR `linalg` → `affine` → `vector` SIMD & `std.par` (Week 37 — `avocet-codegen-mlir`, `stdlib/std/par.avo`, `runtime/avocet-rt`, `avocet-codegen-cranelift`)**:
  - Added canonical `stdlib/std/par.avo` (`map`, `zip_map`, `reduce`, `scale_add`, `dot_f32`/`f64`, `sum_*`).
  - Implemented producer-consumer loop fusion, `linalg.generic` lowering, One-Shot Bufferization with in-place FBIP reuse, FMA contraction (`vector.fma`), and `affine`/`vector` auto-vectorization for **AVX-512**, **AVX2**, **ARM NEON**, and **RISC-V RVV** (`vector.vscale`) with LLVM vector IR emission (`avocet emit-mlir --lower-linalg` / `--simd <target>`).
  - Added hardware AVX2+FMA / ARM NEON runtime SIMD kernels (`runtime/avocet-rt/src/simd.rs`) and Cranelift `std.par` lowering; verified `scale_add` (**91.9%**, `11.52 GB/s`) and fused `dot_reduce` (**91.3%**, `38.44 GB/s`) parity vs manual C AVX2+FMA `<immintrin.h>` (`tests/benchmarks/simd_report.md`).
- **Core WebAssembly (`wasm32-wasip2`) & WIT generation (Week 38)**:
  - Added single-threaded non-atomic RC lowering and WIT declaration generation for public types and functions.
  - The encoder emits core `.wasm` with scalar exports and contract traps. The experimental `.component.wasm` contains metadata and a core module. Canonical ABI lifts and component exports remain pending.
  - Node.js and Python host fixtures load the core module and call its exports.
- **ARM64 & RISC-V Cross-Compilation & 4-Target CI Matrix (Weeks 39–40 — `avocet-codegen-mlir`, `avocet-codegen-cranelift`, `runtime/avocet-rt`, `.github/workflows/`)**:
  - Enabled Cranelift `x86`, `arm64`, and `riscv64` native object cross-compilation (`avocet build --target=aarch64-unknown-linux-gnu|aarch64-apple-darwin|riscv64gc-unknown-linux-gnu|wasm32-wasip2`) and target-matched LLVM triples/datalayouts/SIMD ISAs (`avocet emit-mlir --target=...`).
  - Hardened `avocet-rt` with ARM64 NEON intrinsics and RISC-V RVV-friendly unrolled kernels, added 4-target QEMU CI job (`cross-target-matrix`), and published [`docs/reports/release-validation/v0.1.0-beta.2-release-validation.md`](docs/reports/release-validation/v0.1.0-beta.2-release-validation.md).

## [0.1.0-beta.1] - 2026-12-08

Phase 2 (Weeks 23–32) added Cranelift AOT binaries, library-level salsa incremental caching, MLIR text analysis and experimental LLVM IR, and package workspaces. Both native build modes use Cranelift AOT.

### Added

- **Cranelift AOT Native Binaries & Static `avocet-rt` Linking (Week 23 — `avocet-codegen-cranelift`, `avocet-cli`, `runtime/avocet-rt`)**:
  - Added `cranelift-object` `.o`/`.obj` emission and automatic host linker integration (MSVC `link.exe`, `cc`/`clang`/`gcc`) producing standalone executables statically linked against `avocet-rt`.
  - Wired `avocet build` (`--emit-obj`, `-o`) and `avocet run` CLI commands for single files and workspaces.
- **Fine-Grained `salsa` Incremental Cache & 10k-Line Benchmark (Week 24 — `avocet-hir`, `avocet-mir`, `avocet-codegen-cranelift`)**:
  - Span-free `ModuleInterface`/`ModuleExport` early-cutoff queries and span-independent structural MIR fingerprints (`hash_mir_fn`) enabling single-function recompilation.
  - The [10k-line library benchmark](docs/reports/benchmarks/week24-incremental-build-10k-lines.md) recorded **8.22 ms** in the Release profile for a single-function edit (one recompiled, 439 cached). CLI builds use a fresh pipeline.
- **Structured Concurrency (`async`/`await` & `task.scope`) and Atomic RC Promotion (Weeks 25–26 — `avocet-mir`, `runtime/avocet-rt`, `stdlib/std/arena.avo`)**:
  - Coroutine state-machine lowering for `async fn`, structured `task.scope` scheduler with cooperative cancellation propagation and LIFO `defer` cleanup on cancel/timeout, and compile-time orphan-task escape check (`E2044`).
  - Iterative O(1)-stack `kind: 00 -> 01` (`ThreadLocal` → `SharedAtomic`) object-tree promotion across `s.spawn(...)` boundaries, verified under Linux nightly ThreadSanitizer (`tsan-audit` CI job, 0 data races).
  - Implemented `std.arena.Pool<T>` and generational value handles `Id<T>` for leak-free cyclic graphs and doubly-linked structures.
- **MLIR text emission, contract BCE & experimental LLVM IR (Weeks 27–29)**:
  - Activated `--features mlir` (default in `avocet-cli`) and implemented the `avocet` MLIR dialect (`avocet.dup`, `avocet.drop_reuse`, `avocet.alloc_at`, `avocet.assume`, `avocet.assert`, `avocet.par_map`, `avocet.task.scope`, `avocet.task.spawn`) with internal verifier and `mlir-opt` CI verification (`avocet emit-mlir`).
  - Implemented `avocet.assume` range/equality propagation eliminating **100%** of inner-loop bounds checks on contracted loops, and progressive lowering to `scf` + `memref` + `arith`.
  - Added MVS `noalias` and `@llvm.assume` to experimental LLVM IR (`--emit-llvm-ir`). The MLIR crate emits text and supports optional external `mlir-opt` verification.
- **Package Manager & Multi-Package Workspaces (Week 30 — `avocet-cli`)**:
  - Implemented `Avocet.toml` manifest parser/writer, deterministic FIPS 180-4 SHA-256 `Avocet.lock` lockfile, local `path` and `git` (`branch`/`tag`/`rev`) dependency resolution with cycle detection, and `avocet pkg init|add|lock|tree`.
  - Connected `avocet check`, `avocet test`, `avocet build [--release]`, and `avocet run [--release]` to multi-package workspaces.
- **Phase 2 CPU Benchmark Suite & Compiler Performance Tuning (Week 31 — `avocet-mir`, `avocet-codegen-mlir`, `avocet-codegen-cranelift`, `tests/benchmarks/`)**:
  - Added 4 core CPU benchmarks (`numeric_loop`, `sort_bench`, `tree_update`, `parser_scan`) with bit-for-bit C `-O3` and Rust `-C opt-level=3` reference implementations.
  - Added MIR hot-loop helper inlining (`inline.rs`), 100% FBIP preserved-field RC elision, MLIR hot-loop optimization (`hot_opt.rs`, `alwaysinline`/`add nsw i64`/stack `alloca`), Cranelift SSA register promotion, Granlund–Montgomery constant division/remainder strength reduction, direct `brif` condition lowering, unsigned range peepholes, flag-loop jump threading, `select` (`cmov`) if-conversion, contract/control-flow BCE, and zero-branch `$unique` FBIP leaf specialization.
- **Phase 2 QA, Benchmark Report & Cross-Platform Release Packaging (Week 32 — `docs/reports/`, `.github/workflows/`, `avocet-cli`)**:
  - Published the [Phase 2 QA report](docs/reports/release-validation/v0.1.0-beta.1-release-validation.md). Three workloads fell short of the C `-O3` target. [Week 31 CPU benchmark](docs/reports/benchmarks/week31-cpu-performance.md)
  - Updated `docs/spec/avocet-spec.md` & `docs/spec/avocet-spec.ko.md` to `spec_version: 0.3.0` (`phase2_release: v0.1.0-beta.1`).
  - Added `beta1_release_qa_e2e.rs` release gate tests and upgraded `.github/workflows/release.yml` with release-profile KPI/MLIR/fuzz gates, native binary smoke tests, and bundled benchmark report + `stdlib/std/arena.avo`.

### Fixed

- **Cross-Platform CRLF Unterminated String Lexing (`avocet-lexer`)**: Stopped `lex_string` on `'\r'` as well as `'\n'` so unterminated string spans and patch columns match identically across Linux LF and Windows CRLF files.
- **Rust 1.99 Strict Clippy Compliance (`avocet-mir`, `avocet-codegen-cranelift`, `avocet-codegen-mlir`)**: Resolved all `collapsible_match` and `while_let_loop` lints for clean `--all-targets --all-features -- -D warnings`.

### Migration Notes (`v0.1.0-alpha.3` → `v0.1.0-beta.1`)

- Core language syntax remains frozen from `v0.1.0-alpha.2`; existing `.avo` files require no source changes.
- Multi-file projects can now adopt `Avocet.toml` manifests and deterministic `Avocet.lock` files via `avocet pkg init` and `avocet pkg lock`.
- Tasks spawned with `s.spawn(...)` that attempt to escape their enclosing `task.scope` are now statically rejected with `E2044`.

## [0.1.0-alpha.3] - 2026-12-07

Phase 2A (Weeks 13–22) added bidirectional typing, CFG MIR, MVS checks, Perceus analyses and runtime support, and native JIT regression coverage.

### Added

- **Bidirectional Static Type Checker, Trait Bounds & Exhaustiveness (`avocet-hir`, `avocet-diag`)**:
  - Contextual bidirectional type inference (`infer.rs`), strict no-implicit-numeric-casts with `E4001` explicit conversion patches, and complete `Option<T>`/`Result<T, E>` `?`/`??` typing.
  - Generic trait-bound checking (`<T: Printable + Describable>`, `E4014`), exhaustive `match` verification with `safe_auto_apply` missing-arm patch generation (`E4012`), and unreachable-arm warnings (`W4013`).
- **CFG MIR, LIFO `defer` & Precision MVS (`avocet-mir`, `avocet-cli`)**:
  - Control-flow-graph MIR (`cfg.rs`, `cfg_builder.rs`) lowering `defer` in strict LIFO order across both normal returns and `?` early returns, inserting `requires`/`old`/`ensures` and `struct invariant` checks, and exposing `avocet check --dump-mir`.
  - Field/index `AccessPath` disjoint aliasing (`E2041`) verified on a 30-case matrix and MVS 2nd-class reference escape ban (`E2043`).
- **Perceus Runtime (`runtime/avocet-rt`)**:
  - RFC-0001 §4.1 64-bit `ObjHeader` (`ref_count` 60b biased `-1`, `kind` 2b `ThreadLocal`/`SharedAtomic`/`StaticConst`, `flags` 2b `FLAG_PINNED`/`FLAG_DEBUG_INVARIANT`), `header_ptr == payload_ptr - 8` allocator, immortal `StaticBox<T>`, and FBIP `avocet_drop_reuse` / `avocet_alloc_at`.
  - Thread-local free-list Deferred Drop (`deferred.rs`) reclaiming 1,000,000-node deep linked lists in **37.86 ms** at O(1) stack depth (0 stack overflows) and supporting frame-budget incremental draining (`137 µs` peak per 256-node slice).
  - Perceus heap strings (`avocet_str_*`), dynamic lists (`avocet_list_*`), and uniform tagged union boxes (`avocet_tagged_*`, including `avocet_tagged_drop`).
  - Thread-local `AuditScope` & `JitAllocScope` leak/double-free/layout-mismatch verifier and fix for a `SharedAtomic` TOCTOU race in `avocet_drop_reuse` (verified across 4,000 concurrent race iterations).
- **Perceus Static Optimization Passes (`avocet-mir`)**:
  - Borrowing inference (read-only params default to `Borrowed`, **0** RC ops in read-only call chains) and Exact Liveness (`perceus.rs`).
  - FBIP reuse analysis & RC elision (`fbip.rs`): `drop(old)` + `StructInit` → `drop_reuse(old)` + `switch_reuse` (`fbip.fast` / `fbip.cow`) achieving **7.04×** speedup and **0** `malloc`/`free` across 100k unique updates.
  - Escape analysis & stack promotion (`escape.rs`): `StackStructInit` and `StackListInit` (`<= 16` elements) with **0** RC ops.
- **Cranelift JIT Perceus, Collections & Generic Monomorphization (`avocet-codegen-cranelift`)**:
  - Worklist-based generic monomorphization (`monomorph.rs`) specializing generic and trait-bounded functions before Cranelift IR lowering.
  - Full native JIT lowering for structs, enums, slices/lists, strings/interpolation, `Option`/`Result`, `match` (nested patterns + guards), `?`/`??`, `for`, LIFO `defer`, `impl`/`trait` methods (`mut self`), and native FBIP reuse CFGs (`jit_node_fbip_native.avo` hitting real `avocet_rt::alloc_stats().reuse_hits`).
- **Memory Stabilization, Profiling Report & 200+ UI Test Suite (`docs/reports/`, `.github/workflows/ci.yml`, `tests/ui/`)**:
  - Published [`docs/reports/memory-audits/v0.1.0-alpha.3-perceus-memory-audit.md`](docs/reports/memory-audits/v0.1.0-alpha.3-perceus-memory-audit.md) with release-mode Perceus benchmarks and memory audit findings.
  - Added Linux nightly ASAN/LSAN for Rust runtime tests. The JIT guard reclaims allocations on teardown, which can mask leaks in compiled programs.
  - Expanded the suite to 204 `.avo` fixtures, including 84 end-to-end `alpha3_*` JIT fixtures, and 66 AI-JSON snapshots. The JIT test harness reclaims remaining allocations.

## [0.1.0-alpha.2] - 2026-12-07

Phase 1 completion release (Release 2, Weeks 7–12): full EBNF grammar frontend (`struct`, `invariant`, `enum`, `trait`, `impl`, generics, multi-file modules, collections, `Option`/`Result`, lambdas, `match` + guards, `for`, `defer`, `async`/`await`), hardened multi-error recovery, canonical idempotent `avocet fmt`, 100k-case `proptest` fuzzing, and Phase 1 freeze of RFC-0001~0005.

### Added

- **Data Types & Invariants (`avocet-parser`, `avocet-hir`, `avocet-mir`)**:
  - `struct` declarations with field defaults and `invariant` boolean clauses, `enum` declarations with unit/tuple/struct variants, `StructLit` construction, and `.` field/variant resolution (`E4008` unknown member, `E4009` missing required field).
- **Traits, Implementations, Generics & Multi-File Modules (`avocet-parser`, `avocet-hir`, `avocet-mir`)**:
  - `trait` (`FnSignature`), `impl [GenericParams] [Path for] Type`, `self`/`mut self` receivers, `Self` type, and call-site generic arguments (`f<T>(args)`).
  - Trait conformance verification (`E4010` missing trait method, `E4008` unknown trait method, `E4003`/`E4001` signature checks), generic substitution/inference (`Ty::substitute`, `Ty::infer_generic_bindings`), and MVS verification (`E2042`/`E2041`) inside `impl` bodies and `mut self` calls.
  - Dependency-ordered multi-file module resolution (`ModuleRegistry`, `lower_project`) for `use Path [as IDENT]` and cross-module `pub` visibility checks (`E4011`).
- **Collections, `Option`/`Result`, Lambdas & `match` (`avocet-parser`, `avocet-hir`, `avocet-mir`)**:
  - Map literals (`{"k": v}`, `{:}`), tuple positional access (`.0`, `.1`), lambdas (`|| expr`, `|x| expr`, `|a: T| { ... }`), `match` expressions with pattern guards (`if`), and rich patterns (wildcard, literals, bindings, tuples, `Ok`/`Err`/`Some`, enum unit/tuple/struct variants).
  - First-class `Ty::Result { ok, err }` & `Option<T>` (`T?`), built-in `Ok`/`Err`/`Some` constructors, `.map`/`.map_err` combinators, and strict `?` propagation / `??` coalescing checks.
- **Control Flow, `defer`, Async Blocks & Hardened Error Recovery (`avocet-parser`, `avocet-hir`, `avocet-mir`)**:
  - `for Pattern in Expr Block`, `defer (Block | Expr)`, and `async { ... }` block expressions.
  - Complete top-level & statement synchronization tables (`is_top_level_sync`, `is_stmt_sync`) verified across 30 broken `.avo` syntax files with zero panics and multi-`E1xxx` AI-JSON snapshots.
- **Canonical Formatter (`avocet fmt`) & 100k `proptest` Fuzzing (`avocet-parser`, `avocet-cli`, `.github/workflows/ci.yml`)**:
  - AST-based canonical idempotent formatter (`format_source`, `format_program`) wired to `avocet fmt <PATHS...> [--check] [--stdout]`, verified `fmt(fmt(src)) == fmt(src)` across all valid UI files.
  - 100,000-case `proptest` lexer/parser fuzzing suite (`fuzz_proptest.rs`) with 0 crashes integrated into CI.
- **Phase 1 Specification Freeze (`docs/rfcs/`, `docs/spec/`)**:
  - Froze RFC-0001~0005 (`v0.1.0-alpha.2`) and synchronized `docs/spec/avocet-spec.md` & `docs/spec/avocet-spec.ko.md` (`spec_version: 0.2.1`).
  - Expanded UI test suite to **105 `.avo` files** and **56 AI-JSON v1.0 snapshots**.

## [0.1.0-alpha.1] - 2026-12-07

First end-to-end vertical slice release (Phase 1A, Weeks 1–6): native Cranelift JIT execution of inline tests with contracts, static MVS aliasing/immutability verification, RFC-0002 AI-JSON v1.0 diagnostics, and built-in `salsa`-backed MCP server.

### Added

- **Workspace & CI (`Cargo.toml`, `.github/workflows/ci.yml`, `.github/workflows/release.yml`)**:
  - Rust Edition 2024 Cargo workspace with 9 core crates and cross-platform CI/release packaging (`x86_64`/`aarch64` Linux, `aarch64` macOS, `x86_64` Windows).
- **AI-JSON v1.0 Diagnostics (`avocet-diag`, `docs/spec/ai-json-v1.0.schema.json`)**:
  - Exact UTF-8/CRLF `ByteSpan` → 1-based `LineCol` mapping, multi-span (`primary` / `conflict` / `secondary`) reporting, `context_symbols`, deterministic `TextEdit` patches, and `validate_v1_schema`.
  - Diagnostic codes `E1001`–`E1030` (syntax & forbidden patterns), `E2041`–`E2042` (MVS aliasing & immutability), `E3012`/`E3013`/`E3099` (runtime contracts & assertions), and `E4001`–`E4007` (type checker & `const`).
- **Frontend (`avocet-lexer`, `avocet-parser`)**:
  - Error-recovering recursive descent + Pratt parser for `fn`, `pub`, `async`, `let`/`mut`, top-level and block-scoped `const`, `use`, `if`/`else`, `while`, `return`, `requires`/`ensures`, `old(...)`, `test`, `assert`, `f32`/`f64`, explicit casts, and native string interpolation (`"val={x}, fmt={y:.2}"`).
  - Dedicated forbidden-syntax diagnostics and `safe_auto_apply` patches for `;` (`E1010`), `::` (`E1011`), `&&`/`||`/`!` (`E1012`), `null`/`nil`/`None` (`E1013`), `try`/`catch`/`throw` (`E1014`), `class` (`E1015`), and `&`/`'a` (`E1016`).
- **Static Analysis (`avocet-hir`, `avocet-mir`)**:
  - Two-pass module symbol table, function-boundary and contract type checking, contextual local type inference, strict no-implicit-numeric-casting, and compile-time `const` validation (`E4007`).
  - MVS exclusive mutable access checker (`E2041`: `primary` + `conflict` spans + `.clone()` patch) and immutability checker (`E2042`: `let mut` / `: mut` patches).
- **Cranelift JIT Backend (`avocet-codegen-cranelift`)**:
  - Native Cranelift 0.116 JIT compilation for `i64`, `f32`, `f64`, `bool`, `const`, control flow, short-circuit `and`/`or`, recursion, explicit numeric casts, and in-place `mut` pointer parameter passing.
  - Runtime `requires` (`E3012`), entry-snapshotted `old(...)` + `ensures` (`E3013`), and `assert` (`E3099`) checks with UB-free thread-local trap unwinding (`bank_ok.avo` executes in `< 10 ms`).
- **Built-in MCP Server (`avocet-mcp`) & CLI (`avocet-cli`)**:
  - Single binary `avocet` with `check`, `test`, and `mcp --transport stdio` subcommands.
  - `salsa` 0.18 incremental virtual buffer engine (`< 10 ms` check latency), `avocet_check`, `avocet_apply_patch`, `avocet_run_tests`, repeat-error `escalation_recommended` guardrail, and compile-time embedded `avocet://spec/compact`.
- **Phase 0 Prototype & Regression Suite (`tools/proto-py/`, `tests/ui/`)**:
  - Stdlib-only Python 3.10+ reference prototype (`avocet_proto.py`) and automated parity comparator (`compare_regression.py`).
  - 59 UI test `.avo` files with `insta` AI-JSON v1.0 snapshots and end-to-end MCP self-healing loop tests.

### Notes (Alpha)

- Syntax, IR, and AI-JSON patch strategies remain subject to refinement across `v0.1.0-alpha.*` releases (next: Release 2 `v0.1.0-alpha.2` covering full EBNF `struct`/`enum`/`trait`/`impl`/`match`/`defer` and `avocet fmt`).
