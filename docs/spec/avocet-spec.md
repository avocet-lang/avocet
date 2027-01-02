---
uri: avocet://spec/compact
spec_version: 0.4.24
language: avocet
file_extension: .avo
cli: avocet
phase1_freeze: v0.1.0-alpha.2
phase2_release: v0.1.0-beta.1
phase3a_release: v0.1.0-beta.2
phase3b_release: v0.1.0-beta.3
phase4a_release: v0.1.0-beta.4
target: Global AI Coding Agents (Vibe Coding / MCP)
approx_tokens: ~4,500
---

# Avocet Language Compact Specification

Avocet is a statically typed, natively compiled, heterogeneous language (CPU, WASM, GPU). It combines Python's conciseness, Rust's memory safety, and C's execution speed—without explicit lifetimes (`'a`) or a garbage collector.

## 1. Golden Rules

1. **Braces, no semicolons:** Always wrap blocks in `{}`. Never end statements with `;`.
2. **Dot separator only:** Use `.` for modules, enum variants, and associated functions (`std.fs`, `Unit.Kelvin`). `::` is a syntax error.
3. **Word logical operators:** Use `and`, `or`, `not`. Never use `&&`, `||`, `!`.
4. **Explicit boundaries, inferred bodies:** Annotate function parameters and specify the return type for functions that return a value. Functions returning `()` may omit `-> ()`. Local `let` bindings infer types.
5. **No implicit numeric casting:** Convert explicitly via constructors (`f64(n)`, `i64(u)`).
6. **Preserve arithmetic intent:** For a fractional result from integer inputs, cast the operands before division (`f64(a) / f64(b)`). Casting the integer quotient retains its truncation.

---

## 2. Syntax & Type Cheatsheet

| Concept | Avocet Syntax | Notes |
| :--- | :--- | :--- |
| Immutable / Mutable | `let x = 10` / `let mut y = 0` | Immutable by default |
| Destructuring | `let (a, b) = pair` / `let (x, (y, _)) = f()` | Tuple, name and `_` patterns, nested freely. A pattern that may not match (`Some(v)`, a variant, a literal) is `E4012`: use `match` |
| Constant | `const MAX: u32 = 100` | Explicit type required. The order of declaration does not matter: `const A: i64 = B * 2` can come before `B`. A constant that depends on itself is `E4007`. An optional constant holds `none` or a constant value |
| Primitives | `i8..i64`, `u8..u64`, `f32`, `f64`, `bool`, `str` | UTF-8 strings. An integer literal must fit its type (`E4001`); `-` directly before a literal is part of it, so `-9223372036854775808` is `i64`'s minimum. Integer arithmetic and integer conversions (including 64-bit signed/unsigned and float-to-integer) are range checked as specified below |
| Collections | `[T]` (list), `{K: V}` (map), `(A, B)` (tuple) | `[1, 2]`, `{"a": 1}`, empty map `{:}`. A one-element tuple is `(T,)`; `(T)` is `T` in parentheses, as `(x)` is `x` |
| Interpolation | `"val={x}, fmt={y:.2}"` | Native in string literals (`{{`/`}}` escapes); `{...}` may hold string literals (`"{xs.join(",")}"`) |
| String escapes | `\n` `\r` `\t` `\0` `\"` `\'` `\\` `\{` `\}`, `\x41`, `\u{AC00}` | `\xHH` is ASCII only (`00`–`7F`); `\u{...}` takes 1–6 hex digits of a Unicode scalar value. Any other escape is `E1005`. `\0` is an ordinary character, but C sees a string end there (`as_c_str`) |
| Optional | `T?` (`Option<T>` sugar), value `none` | Never `null`/`nil`/`None`. A `T` where a `T?` is expected (binding, argument, field, return, branch) becomes `Some(value)`, and `T` is its expected type (`let n: u8? = 5`, `let xs: [i64]? = []`). `T` can be optional itself: an `i64?` given where an `(i64?)?` is expected is wrapped once, so a stored `none` stays distinct from an absent value, while the literal `none` is the outermost `none`. The payload of a written `Ok(value)`, `Err(value)` or `Some(value)` is such a place too. An existing `Result<T, E>`, list, tuple or map is not converted to one with optional parts (`E4001`). The operands of `==` are not wrapped. An optional function value is `(fn(i64) -> i64)?` |
| Result | `Result<T, E>` (`Ok(v)` / `Err(e)`) | Exhaustive error paths (`.map`, `.map_err`) |
| Nesting | up to 8,192 levels | A block, expression, type or pattern inside another adds a level, and so does each operator, call or field of a chain (`a + b + c`, `x.f().g()`). Deeper code is `E1031` |
| Lambda | `\|a, b\| a + b`, `\|\| expr`, `\|x\| { ... }` | Bidirectional type inference |
| Function value | `fn(State, Msg) -> State`; `update`, `ident<i64>`, `ui.text<Msg>`, `Msg.Set`, `\|x\| x + k` | A function, a generic function with explicit type arguments, another module's public function, a tuple variant constructor or a lambda. A synchronous standard library function with one signature is a value too (`std.path.normalize`); `std.math.sqrt` takes the expected float type, otherwise `f64`. A function that accepts several types, such as `std.json.stringify`, is `E4001`: write a closure that calls it. Arguments, returns and captures can be any value type; an indirect call follows the ownership rules of a direct call. `mut` before a parameter type is a part of the function type (`fn(mut i64)`): the call takes a mutable variable, field, element or Map entry and changes it in place, under the rules of `mut` arguments (`E2041`, `E2042`). A function with `mut` parameters is a value of this type (`let step = increment`). `fn(mut i64)` and `fn(i64)` are different types (`E4001`). A closure parameter without a type takes `mut` from the expected function type. A closure literal with a `mut` parameter where the expected type has none, as in `xs.map(\|x: mut i64\| ...)`, is called with a value and changes its own copy. Records (also generic ones), enum payloads, lists, maps, tuples and optionals store function values. A field holding one is called as `app.update(s, m)` or `(app.update)(s, m)`; a method named like a function value field of its type is `E4004`. Function values have no equality and cannot be printed |
| Imports & Privacy | `use std.http` / `use std.json as j` | Cross-module access requires `pub` (`E4011`). When the CLI takes a `.avo` path directly, `use geo.shapes` resolves to `geo/shapes.avo` relative to the entry file's directory. The current manifest build resolves `use geo` to the dependency package's entry module. Qualify imported types with the module name or alias (`sh.Box`, `sh.Shape.Dot(p)`). An unresolved `use` normally reports `E4002`. For Git lock and cache diagnostics in LSP and MCP, see the [package guide](../guides/avocet-pkg.md#잠금-파일이-바뀌는-시점). |
| Build & Run | `avocet build [--release] [--allow-cranelift-fallback]` / `avocet run [--release] [--allow-cranelift-fallback] [-- ARGS]` | Debug uses Cranelift AOT. Host native executable Release compiles every function with MLIR and LLVM `-O3` (including `async` coroutines and `task.scope`), reporting `llvm-modules=i/m` and `llvm-fns=k/n`; if no LLVM compiler is found or any function cannot lower to LLVM, Release fails closed (exit code 2) with diagnostics and install/config guidance. Passing `--allow-cranelift-fallback` opts into the warning-based mixed LLVM/Cranelift or full Cranelift fallback (in workspaces, each module gets its own LLVM object and unlowered functions are reported as `module.function`). Non-host `--target`, `--emit-obj`, and `--fat`/`--strict-gpu` keep their Cranelift paths. |
| Entry Point | `pub fn main()` / `pub fn main() -> i32` | No parameters: read arguments with `std.env.args()`. The returned `i32` is the exit status; `std.process.exit(code)` ends the process early. `main` can be `async`; any other parameter, type parameter or return type is `E4001` |
| API Signature | `pub extern fn read_text(path: str) -> Result<str, str>` | Top-level metadata declaration. `avocet doc` includes declarations marked `pub`. [Declarations of the standard library](#external-function-declarations) are linked to a built-in implementation |
| Packages | `Avocet.toml`, `Avocet.lock`, `avocet pkg <init\|add\|lock\|tree>` | Local path and Git dependencies, multi-package workspaces, and native C library settings |
| Canonical Format | `avocet fmt <paths> [--check]` | Idempotent One-Obvious-Way AST formatter. Preserves one blank line between sibling statements, fields, and variants as a visual separator; collapses runs of blank lines to one. Puts one blank line between top-level declarations, except that consecutive `use` or consecutive `const` declarations get one only where the source has one. Blank lines before and after comments are also kept as one, but those right after an opening delimiter, right before a closing one, and between a documentation comment and its declaration are removed. Files whose line endings are all CRLF keep CRLF. When a comment that ends or occupies a line sits between delimited items, each item gets its own line and the comment stays beside it. When a line exceeds 100 characters, not counting a trailing comment, its delimited lists are split from the outside in, with one item per line and a trailing comma. If the only argument ends with a list, as in `Ok(Report { ... })`, the inner list is split. Operator expressions and strings are not split |

### Package and Workspace Manifests

`Avocet.toml` uses a restricted TOML syntax: tables and dotted tables, double-quoted strings, arrays of strings, dependency inline tables, and `#` comments. Numbers, booleans, single-quoted strings, arrays of tables other than `[[native.build]]`, and keys outside a table are invalid. A manifest contains `[package]`, `[workspace]`, or both; only `[dependencies]`, `[native]` and `[[native.build]]` are additionally accepted. The native tables require `[package]`, so they cannot appear in a workspace-only manifest.

`Avocet.lock` is a deterministic generated lockfile for the resolved graph; each package entry records its name, version, source, release tag and commit of a Git package, checksum, and dependencies. `avocet pkg lock` refreshes it.

`[package]` requires `name`, which cannot be `std` or start with `std.`; `version` defaults to `"0.1.0"`, `edition` to `"2026"`, `entry` to `src/main.avo` or `src/lib.avo` when the former is absent, and `exports` to `[]`. The package name becomes its module name with hyphens changed to underscores. `entry` and exported submodule paths are resolved from the manifest and entry directories respectively. `[workspace].members` defaults to `[]`; each member has its own package manifest. `default-member` (also `default_member`) selects the member for `build` and `run` when `--package` is omitted. A root manifest containing both tables is itself a workspace member. `check` and `test` cover every member; dependencies are resolved but are not workspace members.

Each `[dependencies]` value is a version string or a table containing `path`, or `git` and optionally `tag`; the same fields may be written in `[dependencies.name]`. A dependency must specify `path` or `git`, and its manifest package name must match the dependency key. A Git dependency is the commit of a release tag, `MAJOR.MINOR.PATCH` with an optional leading `v` and pre-release suffix. Without `tag`, the highest stable release tag is selected when the dependency is first locked; `branch` and `rev` are errors. Registry-only version dependencies are rejected until a registry is enabled. Dependency paths are relative to the declaring manifest. In a non-member dependency, native include, library and runtime paths must remain inside that package after resolution. Workspace members may use paths outside their package.

`[native]` and `[native.windows]`, `[native.linux]`, `[native.macos]` accept `libs`, `lib-dirs`, `include-dirs`, and `runtime-files`. Paths are relative to the declaring manifest. The base and target-platform tables append values in order, dropping duplicates at their first position; `libs` replaces header-implied libraries when explicitly set. The target platform selects the platform table (`windows`, `linux`, `apple`/`darwin`/`macos`); `check --target <TRIPLE>` and `build --target <TRIPLE>` select the specified target platform, while `check` without `--target`, `test`, and `run` use the host platform. Every resolved package contributes its settings transitively, with dependent packages ordered before their dependencies for static linking. Active `lib-dirs` and `include-dirs` must exist and active `runtime-files` must be files; non-member dependencies cannot point these paths outside their package. CLI `-l`, `-L`, and `-I` entries follow manifest entries; `-l` also replaces header-implied defaults. `build` copies runtime files beside its output; `run` and JIT runs search the configured library and runtime directories. Same-named runtime files from different packages must have identical contents. `wasm32-wasip2` has no native linking and diagnoses C imports. Unknown tables or keys, invalid types, missing paths and conflicting same-named runtime files are manifest errors.

Each `[[native.build]]` item declares one shared library that `build`, `run` and `test` make from the package's C or C++ sources: `name`, `language` (`"c"` or `"cpp"`, which also takes `.c` files), `kind = "shared"` and `sources` are required, and `include-dirs`, `defines`, `standard` (`"c11"`, `"c17"`, `"c++17"` or `"c++20"`), `libs` and `platforms` are optional. The program links the library and `build` copies it beside the output without further settings. It is built with MSVC on Windows and a GNU toolchain on Linux, for the host only. `check`, `doc`, `pkg`, `build --emit-obj`, the language server and the MCP server run no compiler. The keys and rules are in the [manifest standard](package-manifest.md#6-nativebuild).

### Documentation Comments

Documentation comments are `///` line comments and `/** ... */` block comments. A consecutive run attaches to the next declaration in the same lexical container when only whitespace separates them; blank lines are allowed, but an ordinary comment breaks attachment. `////` and `/***` include the extra marker in the documentation text. The comment is Markdown metadata and does not affect program behavior. `avocet fmt` preserves its form and places it immediately before the declaration. `avocet doc` includes documented public API descriptions in HTML and `llms.txt`; undocumented declarations still show their signatures. Generated HTML escapes raw HTML. Links and images activate only for relative URLs and `http`, `https`, or `mailto` schemes; other schemes remain text. `//!` and `/*! ... */` are ordinary comments, not module documentation.

### Declaration Attributes

> **Status:** implemented as specified in [RFC-0020](../rfcs/0020-language-attributes.md) and verified on Cranelift JIT, Debug/AOT, LLVM Release, and WebAssembly; results are in the [w8 validation report](../reports/release-validation/0.1.4-w8-language-attributes.md).

An attribute is written as `@name` or `@name(key: value, ...)` on its own line before a declaration and its `pub`, `async`, or `extern` keyword. Documentation comments come first and stay attached across attributes. Names and keys are case-sensitive. Arguments are named only, in any order, and each value is a string literal without interpolation (ordinary escapes apply). Calls, names, and other expressions are not arguments. Only the built-in attributes below exist; there are no user-defined attributes and no conditional compilation.

| Attribute | Arguments | Allowed on | Effect |
| :--- | :--- | :--- | :--- |
| `@inline` | none | functions and methods with a body, including `async fn` and trait implementation methods | Asks the compiler to prefer inlining. A hint only: it may be ignored and never changes results, evaluation order, ownership, traps, contracts, or ABI |
| `@deprecated` | `since`, `replacement`, `note` (all optional) | functions, inherent methods, trait method declarations, `extern fn`, structs, enums, traits, `const` | Each use warns `W4025`. The declaration itself does not warn |
| `@experimental` | `since`, `note` (all optional) | same as `@deprecated` | Each use warns `W4026`. No opt-in or feature flag is required |

- `since` is a version of the package that owns the declaration (the toolchain version for the standard library). Only its format is checked, as for a package version; it is not compared with the current version.
- Uses include calls, function values, type references (annotations, literals, variant paths, trait bounds, `impl ... for`), and `const` reads, in the same module, the same package, or another package. A `use ... as` alias reports the original declaration. Calling a trait method through an implementation or a generic bound reports the trait method's state, so trait implementation methods cannot carry `@deprecated` or `@experimental`. One use path reports at most one warning of each kind, listing every affected declaration with its location and arguments. Warnings never fail a build. `check`, `build`, `run`, and `test` report them in both diagnostic formats, also when a workspace build is reused from its cache; `run` writes compiler diagnostics to standard error so that standard output carries only the program's output ([CLI reference](../reference/cli.md#진단-출력)).
- Both state attributes may appear on one declaration. Modules, fields, enum variants, parameters, locals, expressions, `use`, `impl`, and `test` take no attributes.
- Errors: unknown attribute `E4020`, invalid argument (unknown key, non-string or interpolated value, malformed version, empty `()`) `E4021`, unsupported target `E4022`, duplicate attribute `E4023`, duplicate argument `E4024`. Malformed syntax uses the existing codes: a missing name or `:` is `E1021`, a missing value `E1023`, and an unclosed parenthesis `E1025`.
- `avocet fmt` writes one attribute per line, sorted by name, with arguments in the order listed above; it keeps comments and does not remove duplicates.

```avocet
/// Parses a value.
@deprecated(since: "0.2.0", replacement: "parse_fast", note: "Use the faster parser")
@inline
pub fn parse(input: str) -> i64? {
    return input.trim().parse_int()
}
```

### First-Line Shebang

Avocet treats a line starting with `#!` at byte offset zero of an `.avo` source as a comment ending at LF, CRLF, or EOF. Leading whitespace, a UTF-8 BOM, or an earlier line leaves `#!` subject to normal lexical rules. The formatter keeps the line and its contents at the start of the file, and diagnostics use original source positions. Avocet tools leave the line's contents uninterpreted. The CLI entry point is `avocet run`.

### Package Modules and Exports

In a manifest build, a package can import its own `.avo` files using `use`. For local imports, resolve dotted paths relative to the package entry file's directory, including from nested modules. A custom `[package].entry` sets that directory in the same way.

The optional `[package].exports` array lists the exact dotted module paths available to other packages. An omitted or empty list keeps every submodule internal. The entry module remains available as `use pricing`. Within an exported module, only `pub` items are available to other modules. Every listed module is a compilation root alongside the entry module, even when the entry module does not import it.

```toml
[package]
name = "pricing"
version = "0.1.0"
exports = ["amounts"]
```

With `src/lib.avo` as the entry file, a consumer can import `src/amounts.avo` as `use pricing.amounts`. A file such as `src/internal.avo` is accessible only within `pricing` unless its module path is listed.

If the first segment of a `use` path matches a dependency package name available to the importing package, resolve the entire path in that package. `use pricing.amounts` looks for `amounts` in the `pricing` package's exports. A missing or private submodule is an error. The resolver does not search the importing package's local `pricing/amounts.avo`, even when that file exists. Local path lookup applies when there is no matching package name. Standard library and FFI imports follow their existing rules.

A public signature cannot name a private type (`E4028`). The rule covers the parameters and the return type of a `pub fn`, of a `pub` method, and of every method of a `pub trait`, including types nested in lists, maps, tuples, optionals, `Result`, function types and type arguments. Methods in an `impl` whose target type is private or has a private type argument are exempt, because no other module can call them. Type parameters are not private types, and `pub extern fn` metadata is not checked. The rule is the same on every target. Make the type `pub`, or remove `pub` from the function.

```avocet error=E4028
struct Row { id: i64 }

pub fn first(rows: [Row]) -> i64 {   // E4028: `Row` is private
    return rows[0].id
}
```

A struct field without `pub` can be named only in the module that defines the struct (`E4011`). The rule covers reads, assignments, method receivers, `mut` arguments and struct literals. Access depends on the module where the code is written, so an `impl` in another module has no access to private fields. Whole values can be passed, stored and compared with `==` anywhere.

```avocet
pub struct Counter {
    count: i64          // named only in this module
    pub tag: i64 = 0
}
```

A struct literal in another module must omit private fields, which take their defaults. If a private field has no default, other modules cannot build the value with a literal (`E4011`), and the defining module provides a function that creates it.

The fields of an enum variant are as visible as the enum and take no `pub` (`E1020`).

A struct that a WASM component exports cannot have private fields (`E4017`), because the host can read and set every field of a WIT record. This applies to each non-generic `pub struct` of the entry module and to the structs of other modules that its public declarations use.

Native builds support calls across package modules. WebAssembly builds currently report a lowering error for those calls.

A function of an `impl` without `self` belongs to the type and is called on it: `Point.origin()`, `lib.Counter.new()`. A call on a value (`p.origin()`), a call of a method with `self` on the type (`Point.moved()`), and a call through a type parameter are `E4008`. The type arguments of a generic type are inferred from the arguments and the expected type, or written after the function name (`Box.empty<i64>()`), those of the type first. A local variable, constant or function with the name of the type hides the type. A function cannot have the name of a variant of its enum (`E4004`). Visibility, default arguments, `await` and contract rules are those of other functions.

A trait implementation keeps the types and the `mut` of `self` and of every parameter of the trait method (`E4001`). A type has one inherent method of each name and one implementation of each trait, also across separate `impl` blocks (`E4004`). A type name takes exactly as many type arguments as its declaration (`E4003`). The implementation of a generic trait writes the trait's type arguments (`impl Convert<str> for Celsius`), and each type parameter of the trait stands for its argument. Implementations with different type arguments are still implementations of one trait, so a type has only one of them. A bound cannot name a generic trait (`E4003`). Several traits of a type may declare a method of the same name. A bound (`T: Named`) selects the method of its trait. A call on the type itself takes the type's inherent method, and is `E4008` when it has none and several traits declare the method.

A trait can be implemented for any type: a struct or enum, a type of another module or of the standard library, a built-in type (`i64`, `str`), a built-in form (`[T]`, `{K: V}`, `T?`, `Result<T, E>`, tuples, function types), or a generic type with fixed arguments (`impl Tag for Box<i64>`). It cannot be implemented for every type (`impl<T> Tag for T`, `E4001`). Methods without a trait need a named type that the program defines (`E4001`). An implementation applies when the type matches its target and the type arguments satisfy its bounds. A built-in method comes before a trait method of the same name; a bound still selects the trait's. A module that implements a trait already implemented for the type in a module it uses, directly or indirectly, or that uses two such modules, is `E4004`.

Generic functions, methods with their own type parameters, and methods of generic impls are compiled once for each set of type arguments a program uses. This includes calls from other modules and packages with the caller's own types, such as `ui.text<Msg>("x")` or `mid.wrap(user)`. The defining module compiles each instance and can use its private items. An instance borrows every argument. A generic function that reaches itself with an ever larger type, as `f([x])` does in `f<T>(x: T)`, would need endless instances and is `E4031`; the compiler reports it when a type argument is nested more than 64 levels deep or consists of more than 1,024 types.

Type arguments the arguments do not determine come from the expected type: a `let` annotation, a `return`, a parameter, a struct field, a list element, an `if` or `match` branch, or a default. The expected type also reaches nested calls, so in a function returning `ui.Node<Msg>`, `return ui.column([ui.text("a")])` calls `column<Msg>` and `text<Msg>`. Arguments inside list, tuple and optional values bind type parameters too (`first([1, 2])`, `left((x, 1))`, `or_else(none, 4)`), and one list element can fix the type of the others (`column([text("a"), button("b", Msg.Inc)])`). Arguments take precedence: an argument whose type conflicts with the expected type is `E4001`. A type parameter that nothing binds is `E4001` naming the parameter (`Cannot infer type parameter 'M' of 'text' ...`), with a patch that writes the type arguments. The same holds for generic enum variants (`Node.Text("x")`, `Node.Empty`) and generic struct literals (`Box { items: [] }`); annotate the binding or write the type arguments. A bound of another module's generic function, such as `T: Named` in `lib.first_name`, is checked against that module's trait, so the caller's own types that implement `lib.Named` satisfy it. A type argument of a struct or enum must satisfy the bounds of the declaration wherever the type is written or a value of it is built (`E4014`), and `impl<T> Ranked<T>` may use the bounds that `Ranked` declares for `T`. The bounds of an `impl` hold in all its methods, and calling one of them requires type arguments that satisfy these bounds (`E4014`).

A `let` without an annotation whose value leaves part of its type open (`none`, `Ok(x)`, `Err(e)`, `[]`, `{:}`) takes the rest from the uses that expect a type: an assignment, a `return`, a tail expression, an annotated `let`, an argument, a struct field, a tuple or list element, an enum payload, or an `if` or `match` branch it joins. So `let out = none` followed by `return out` in a function returning `Id<Item>?` stores `out` as `Id<Item>?`. Copies made while the type was open (`let copy = out`) take the same type. In a `T?` slot a plain value is boxed as `Some(value)`, so the binding takes `T`, not `T?`. Annotate a binding that no use types.

A parameter or field with a default (`size: i64 = base_size()`, `items: [i64] = []`) may be omitted. A default is an ordinary expression with the declared type. It cannot use other parameters, `?`, or itself. It is evaluated again on every call or construction that omits the value, after the values that are given. Names in a default resolve in the declaring module, so a default of another module's function, method, struct, or struct variant may use that module's private items, and a caller's item of the same name does not replace them. Defaults of other modules work in `check`, `test`, and native builds.

### External Function Declarations

Use `[pub] extern [async] fn` at the top level to record a function signature for documentation. The signature can include generic parameters, a return type, and `requires` or `ensures` clauses. End the declaration after the signature or its last contract clause, without a body or semicolon.

```avocet
pub extern fn read_text(path: str) -> Result<str, str>
pub extern async fn get_json<T: Deserialize>(url: str) -> Result<T, str>
pub extern fn sleep(d: Duration)
```

`avocet doc` includes public signatures and their contract text. In a program these declarations are metadata, with no callable symbol or runtime contract check. Import a standard-library module such as `use std.fs` to call its built-in API. Import C and Python functions with `use c` and `use py`. [Zero-Cost C & Python FFI](#7-zero-cost-c--python-ffi)

In the sources of the standard library, the same declarations are linked to implementations in the toolchain. `use std.*` always resolves to the sources built into the toolchain; a `std/` folder or a package of the program cannot replace them. A function or type that a `std` module does not declare `pub` does not exist (`E4002`). The `requires` and `ensures` of a linked function are checked by the rules of any function (`E3012`, `E3013`), and a violation points at the call in the program. An async function checks `requires` when it first runs and `ensures` when it completes normally.

An `extern struct` is a type whose layout the toolchain defines. Only the standard library can declare one (`E4036`).

```text
pub extern struct Id<T> {
    pub index: u32
    pub generation: u32
}
```

Only functions and methods of the standard library create its values. Its fields are read-only properties: a literal, an assignment to a field, and a struct pattern that takes the value apart are `E4037`. These types are `Pool` and `Id` of `std.arena`, `Duration` and `Instant` of `std.time`, the handles of `std.net`, `std.http` and `std.db`, and `std.tensor.Tensor`. `std.url.Url`, `std.io.IoError`, `std.json.JsonError` and `std.process.ProcessOutput` are ordinary `pub struct` types.

### Data Definitions & Control Flow

```avocet
pub struct User {
    pub id: u64
    pub name: str
    pub age: u8 = 0
    invariant age <= 150       // Checked on construction and when `age` changes
}

pub enum Status {
    Active
    Suspended(str)
}

pub enum Maybe<T> {              // Generic enums: `Maybe.Just(5)` is `Maybe<i64>`
    Just(T)
    Nothing
}

pub struct Box<T> {
    value: T
}

pub trait Display {
    fn show(self) -> str
}

impl Display for User {
    fn show(self) -> str {
        return "{self.name} (#{self.id})"
    }
}
```

```avocet fragment=statements
let b = Box<str> { value: "a" } // Explicit type arguments on a struct literal
let mut t = (1, "one")
t.0 = 2                          // Tuple element assignment (copy-on-write when shared)

// `if` and `match` are expressions
let msg = match status {
    Status.Active       => "ok"
    Status.Suspended(r) => "blocked: {r}"
}

for item in items { println(item) }
for i in start..end by step { println(i) } // half-open integer range
while n > 0 { n -= 1 }
```

An integer range is half-open: it includes values before `end` in the direction of `step`. `start`, `end` and an explicit `step` have the same concrete integer type; the default step is `1`. A zero literal is a type error and a dynamically zero step traps when iteration starts. Negative steps require a signed integer. A range in the opposite direction, or with equal endpoints, is empty. `enumerate()` eagerly returns owned `(i64, item)` pairs with indices starting at zero. Lists and ranges return a list of their items; Maps return `(index, (key, value))` pairs in the Map's unspecified traversal order.

### Core Library (`std.core`, `std.collections`, `std.arena`, `std.fs`, `std.path`, `std.time`, `std.env`, `std.io`, `std.process`)

Built-in methods need no `use`. `value.clone()` works on every value type and returns an independent value, unless the type declares its own `clone`. List `push`, `pop`, `insert`, `remove` and `clear` mutate their receiver with copy-on-write. `pop()` and `remove(index)` return `Some(value)` when an element is removed and `none` when the list is empty or the index is out of range. `insert(index, value)` accepts `0..=len` and traps outside that range. `clear()` returns unit. These methods are supported on Cranelift JIT, Cranelift Debug and AOT, LLVM Release and WASM. Other list methods return new values. `map`, `filter`, `count` and `fold` visit every element unless a trap or an observed task cancellation ends the execution; `find`, `any` and `all` stop at the first element that decides the result. They run immediately in list order and call the closure exactly once per visited element. On an empty list `map` and `filter` return `[]`, `count` returns `0`, `find` `none`, `any` `false`, `all` `true` and `fold` its initial value. The result of each `fold` call is the state passed to the next one, and the last state is returned. A closure that changes the source variable does not change the elements, order or length of the list being visited. A closure written inline in the call can read the enclosing function's locals and update its `mut` variables; later calls and the code after the method see the update. It can use `await` where the enclosing code can, and each call ends before the next element. A `return` in a closure ends only its current call, whether the closure is written inline or is a value. A closure written inline cannot use `?` (`E4015`). An unknown method is `E4008`, with a safe rename patch for common names from other languages (`length` → `len`, `to_uppercase` → `to_upper`).

| Receiver | Methods |
| :--- | :--- |
| `str` | `len`, `is_empty`, `contains`, `starts_with`, `ends_with`, `find(s) -> i64?`, `trim`, `trim_start`, `trim_end`, `to_upper`, `to_lower`, `replace(from, to)`, `repeat(n)`, `split(sep) -> [str]`, `lines`, `chars`, `slice(start, end)` (byte offsets), `compare(s) -> i64`, `parse_int() -> i64?`, `parse_float() -> f64?`, `pad_left(width, fill)`, `pad_right(width, fill)`; `<`/`<=`/`>`/`>=` compare strings |
| numbers | `to_str`, `abs`, `min(x)`, `max(x)`, `clamp(lo, hi)`; floats add `to_fixed(digits)` and `sqrt()` |
| `[T]` | `len`, `is_empty`, `push`, `pop() -> T?`, `insert(index, value)`, `remove(index) -> T?`, `clear()`, `get(i) -> T?`, `first`, `last`, `contains`, `index_of -> i64?` (both compare with `==`), `slice(start, end)`, `concat`, `reversed`, `sorted` (numbers, `bool`, `str`), `sort_by(\|a, b\| a < b)` (stable), `sum`, `min`/`max -> T?`, `join(sep)` (`[str]`), `enumerate() -> [(i64, T)]`, `map`, `filter`, `any`, `all`, `count`, `find -> T?`, `fold(init, \|acc, x\| ...)` |
| `{K: V}` | `contains(key) -> bool` checks key presence without reading or copying its value; `get(key) -> V?` returns an owned value when present and `none` otherwise; `remove(key) -> V?` removes and returns the owned value or `none`; `keys() -> [K]` returns owned keys in unspecified order; `enumerate() -> [(i64, (K, V))]` eagerly returns entries with indices in unspecified traversal order |
| `Pool<T>` | `Pool.new<T>()`, `Pool.with_capacity<T>(n)`, `insert(v) -> Id<T>`, `get(id) -> T?`, `set(id, v) -> bool`, `remove(id) -> T?`, `contains`, `len`, `is_empty`, `clear` |
| `Id<T>` | Opaque handle with read-only `index` and `generation` (`u32`); constructed only by a pool; equality includes pool identity. Internally a 128-bit value containing a private `u64` pool identity and a packed `(generation << 32) \| index` word. `Id<T>?` is allocation-free and has the same size |
| `std.fs` | `read_bytes`, `write_bytes`, `read_text`, `read_lines`, `write_text`, `write_new`, `append_text`, `exists`, `is_file`, `is_dir`, `create_dir` (with parents), `list_dir` (sorted), `file_size`, `modified_ms`, `copy`, `rename`, `rename_new`, `remove_file`, `remove_dir`, `remove_dir_all`, `temp_dir`, `current_dir`. Fallible calls return `Result<T, str>`; the error starts with a stable kind: `NotFound:`, `PermissionDenied:`, `AlreadyExists:`, `DirectoryNotEmpty:`, ... `write_text` and `rename` replace an existing target; `write_new` and `rename_new` preserve an existing destination and return `AlreadyExists:` |
| `std.path` | Lexical, `/` on every OS: `join`, `parent -> str?`, `file_name`, `stem`, `extension`, `with_extension`, `is_absolute`, `normalize`, `components`, `to_native`, `separator` |
| `std.env` | `args() -> [str]` (the program path, then each argument, as UTF-8; a JIT `test` sees `[source file]`), `var(name) -> str?` |
| `std.io` | `eprint(text)`, `eprintln(text)`: standard error, unbuffered; `print(value)` and `println(value)` write standard output. `println` appends LF. `read_line() -> Result<str?, std.io.IoError>` reads standard input |
| `std.process` | `exit(code)`: flushes standard output and ends the process with status `code`, skipping pending `defer` bodies. A body may end with it instead of `return`. In `avocet test` it ends the whole run. `run` executes a child and captures its streams |
| `std.time` | `now() -> Instant`, `unix_ms()`, `sleep(d)`, `sec`/`ms`/`us`/`ns(n)`, `secs_f64(x) -> Duration`. `Duration`: `+`, `-`, `==`, `<`, `as_nanos`/`as_micros`/`as_millis`/`as_secs`, `as_secs_f64`, `mul`, `div`, `abs`, `"{d}"` → `1.5s`. `Instant`: `elapsed`, `since(earlier)`, `plus(d)`, `<` |

Format specs in interpolation: `{value:[[fill]align][+][0][width][.precision][type]}` with align `<` `>` `^` and type `x` `X` `b` `o` (integers) or `e` (floats, scientific). `str`/`bool` accept only fill, align and width. Invalid specs are `E4016`.

Modules are called as `std.fs.read_text(p)` or, after `use std.fs`, as `fs.read_text(p)`. `std.fs`, `std.path`, and `std.time` run on native targets and in `wasm32-wasip2` components. Guest file access requires a host-preopened directory. The guest `fs.temp_dir()` returns `/tmp`, which the host must preopen for temporary file access. `std.io.read_line` also runs in `wasm32-wasip2`. `std.env`, `std.process`, and `std.io` stderr helpers are native-only.

`std.fs.write_new` creates the destination exclusively and then writes the contents. A write failure after creation can leave a partial file. `std.fs.rename_new` requests a move without replacement on Windows. Other native targets and WASI create a hard link to the file at the destination and then remove the source. Failure to remove the source after linking can leave both names. After success, the destination names the file and the source name is gone.

`exists`, `is_file`, and `is_dir` return false for a missing entry or a metadata lookup error. Fallible file operations use target error-kind prefixes including `NotFound`, `PermissionDenied`, `AlreadyExists`, `InvalidInput`, `InvalidData`, `Interrupted`, `NotADirectory`, `IsADirectory`, `DirectoryNotEmpty`, `Unsupported`, and `Other`. Native mappings also include `FileTooLarge` and `TimedOut`. The WASI mapping defaults to `Other`. OS error details after the prefix are for presentation.

An `Id<T>` contains a pool identity, slot index, and generation. Every new pool receives a unique, non-reused nonzero 64-bit identity within the process. Identity equality compares those three values; it does not establish that either handle currently accesses a live object. Passing an ID from another pool to `get` or `remove` returns `none`; passing one to `contains` or `set` returns `false`.

A new slot starts at generation 1. A live slot has a nonzero generation and a value; a free slot has a nonzero generation and no value and occurs exactly once in the free list; a retired slot has generation 0 and no value and never occurs in the free list. Removing or clearing a live slot below `u32::MAX` increments its generation and makes it free. Removing or clearing a live slot at `u32::MAX` retires it permanently. Generation 0 is an internal retired-slot sentinel only: it is never issued in a live ID, and nonzero live/free generation never becomes 0. Generation never wraps. `clear` leaves existing free and retired slots unchanged. Storage relocation or capacity reduction preserves the pool identity, logical slot-index/generation history and retired state; it cannot make a prior ID issuable again.

If pool identity space is exhausted, `Pool.new` or `Pool.with_capacity` traps with `E3026` (`pool_identity_exhausted`); if no reusable slot and no fresh `u32` slot index remain, `Pool.insert` traps with `E3026` (`pool_slot_identity_exhausted`). These identity-exhaustion failures are distinct from memory or target address-space exhaustion. Both diagnostics include `kind` and `operation` and point to the failing call. Arguments retain their normal evaluation contract; after they are evaluated, an identity-exhaustion failure changes no Pool slot, generation, free-list membership, live value, or input-value ownership.

Value copies and copy-on-write branches share the pool identity, so IDs created before copying resolve in either copy. Independently mutated copies can create IDs with the same slot and generation; those IDs can resolve to different values across the copies, the runtime does not detect that collision, and the programmer must not mix IDs created after copying between copies. Pool identities are process-local, not durable identifiers. `Id<T>` remains a 128-bit, allocation-free handle and is not added as a Map key type.

### Strings and Standard Output

Triple double quotes (`"""`) delimit a multiline `str`. The value includes every space, indentation character, LF, and CRLF between the delimiters, including a newline immediately after the opener or before the closer. The first unescaped triple quote outside an interpolation ends the literal. Escapes and interpolation follow the same rules as ordinary strings. `avocet fmt` preserves the spelling of multiline literals.

`left + right` concatenates two `str` values as UTF-8 in left-to-right order. A string operand requires another string operand.

`print(value)` writes the formatted value to stdout. `println(value)` writes the same formatted value followed by one LF, including when the value is empty or already ends in a newline. The built-in output types are `str`, integers, floating-point numbers, and `bool`. Strings are written without quotes or escaping; integers use base-10 digits without grouping; floating-point values use the shortest decimal representation of their value (`f32` is widened to `f64` before formatting); booleans are `true` and `false`. These rules apply both to direct output and to `{value}` interpolation. Interpolation format specs follow the rules above: integer `x`, `X`, `b`, and `o` select hexadecimal, uppercase hexadecimal, binary, and octal; floating-point `e` selects scientific notation; `.precision` sets fractional digits for numbers and the maximum number of Unicode scalar values for strings; fill, alignment, sign, zero padding, and width follow the parsed spec. `bool` and `str` accept fill, alignment, and width, and `str` also accepts precision.

Named user-defined values can be printed or interpolated only when their type implements `Display` with `fn show(self) -> str`. A type parameter with the bound `T: Display` can be used in the same way. Avocet calls `show` and writes the returned string without adding quotes or escaping. A format spec on a `Display` value is applied to that returned string using the `str` rules. Built-in compound values such as tuples, lists, maps, options, and results, and named user-defined types without a matching `Display` implementation, are compile-time errors; their internal representations are never printed. Human-readable `avocet test` displays test output. AI-JSON and editor and MCP test integrations reserve their output for reports.

### Binary Files, URLs, and MIME Types

`std.fs.read_bytes(path) -> Result<[u8], str>` reads the entire file. `std.fs.write_bytes(path, bytes) -> Result<(), str>` writes the bytes as supplied, creating or truncating the file. Both run on native targets and in WASI preopened directories.

`std.url.parse(input) -> Result<std.url.Url, str>` parses an absolute URL on native and WASI targets. The result holds `scheme: str`, `host: str?`, `port: i64?`, `path: str`, `query: str?`, and `fragment: str?`. The parser normalizes known default ports to `none`. Path, query, and fragment use the serialized URL form, with percent encoding preserved. `std.mime.from_extension(extension) -> str?` looks up common extensions case-insensitively and accepts one leading dot.

### Standard Input

Synchronous `std.io.read_line()` uses the process stdin on native targets and the host-provided stdin on `wasm32-wasip2`. An empty line returns `Ok(Some(""))` and EOF before any bytes returns `Ok(none)`. It removes LF and CRLF terminators and returns an unterminated final line once. On read failure or invalid UTF-8, `std.io.IoError.message` contains an error kind followed by the stdin error details. Invalid UTF-8 uses the `InvalidData` kind. Tests executed by the MCP or LSP server receive an `Unsupported` error for standard input.

### Subprocesses

`await std.process.run(program, args, input, timeout_ms, max_output_bytes)` runs a host executable with a separate list of arguments. The signature takes `str`, `[str]`, `[u8]?`, `i64`, and `i64` and returns `Result<std.process.ProcessOutput, str>`. Windows accepts executable names with or without the `.exe` extension. A call runs in an async context.

Both limits must be positive. The timeout is in milliseconds and covers the child and its streams. The byte limit applies to each output stream independently. `none` gives the child immediate stdin EOF. When input bytes are provided, the runtime writes them while draining stdout and stderr, then closes stdin. Both output fields are raw `[u8]`.

`ProcessOutput.exit_code` carries the normal exit status, including nonzero status, and `signal` is zero. For Unix signal termination, `signal` carries the signal number and `exit_code` is zero. Start and I/O failures return errors with a kind prefix. Output overflow uses `FileTooLarge`, timeout uses `TimedOut`, and cancellation uses `Interrupted`. On I/O failure, overflow, timeout, or cancellation, the runtime terminates and waits for the direct child before returning. `wasm32-wasip2` diagnoses subprocess execution as unavailable.

### JSON (`std.json`)

`encode<T: Serialize>(value: T) -> str` and `decode<T: Deserialize>(text: str) -> Result<T, JsonError>` use type layouts resolved at compile time. `encode` infers `T`, and `decode<T>` takes an explicit type. The compiler derives both marker traits from the type's structure. Generic functions can use these markers as bounds, for example `fn to_json<T: json.Serialize>(value: T) -> str` after `use std.json`. The call that chooses the converted type must be in a module that can access all of its fields, including those of nested structs (`E4011`). `std.http.get_json<T>` follows the same rule.

The native codec supports unit as `null`, booleans, strings, integers through `i64` and `u32`, floats, lists of scalar values or strings, and tuples of those scalar, string, or list types. String-keyed maps support scalar, string, list, and nested map values, with map integers limited to `i64`. Records support `()`, `bool`, `i64`, `f32`, `f64`, `str`, lists of those scalar types or strings except `()`, and nested records. Records must be concrete and acyclic, with at most eight levels of record nesting. Scalar and scalar-list optionals can be encoded as `null` or their contents. Optional decoding, optional record fields, enums, generic records, callables, and WebAssembly are currently unsupported.

Record fields encode in declaration order, and map keys encode in bytewise order. Decode requires every record field, including fields with declaration defaults, and rejects unknown or duplicate fields, duplicate map keys, malformed input, and out-of-range numbers. `JsonError` exposes `msg: str`, `line: i64`, and `column: i64` from the parser. Non-finite float values encode as `null`. Decoded records run their construction invariants before returning, and a failed invariant raises the usual `E3014` contract trap.

Core WebAssembly sends `print` and `println` output to WASI Preview 1 `fd_write`. The WASI Preview 2 component adapts that output to the Preview 2 stdout stream and exposes public functions through the canonical ABI. Both functions support strings, integers other than `u64`, and booleans on WebAssembly. The guest uses growable linear memory for lists, strings, enum payloads, pools, and maps, and frees an object for reuse when its last reference goes away. WASM executes `std.par` operations as ordinary loops. Floating-point and `u64` output and explicit interpolation formats remain future work.

```avocet fragment=collections
let names = scores.filter(|s| s.points > 5).sort_by(|a, b| a.points > b.points).map(|s| s.name)
let line = names.join(", ")
println("{line} | {total:>6} | {ratio:.2} | {code:04x}")

let mut graph = Pool.new<Vertex>()
let a = graph.insert(Vertex { edges: [] })
graph.remove(a)                       // `a` is now stale: graph.get(a) == none
```

---

## 3. Memory Model & Aliasing Rules (MVS + Perceus)

Avocet uses **Mutable Value Semantics (MVS)** and compiler-managed **Perceus** reference counting with in-place reuse (FBIP).

1. **Second-class references:** References (`&T`, `&mut T`) do not exist as storable types; you cannot store references in structs or return them from functions.
2. **Value passing & `mut` params:**
   - Default params (`u: User`) are passed as zero-copy read-only borrows.
   - Use `mut` (`bal: mut i64`) only when mutating the caller's variable in place.
   - A `mut` argument is a mutable variable, or a field, tuple element, list element or map entry inside one (`swap(ps[i].x, ps[j].y)`). The call updates only that place. Its receivers, indexes and keys are evaluated once, in argument order, and stay fixed; bounds and keys are checked after every other argument has been evaluated. A failed check makes no call. C and Python functions and `ffi.addr_of` take only a variable.
3. **Exclusive Mutable Access (`E2041`):**
   - Never pass the same variable to two `mut` parameters in a single call.
   - `transfer(acc, acc, 100)` → Compile error (`aliasing_violation`). Use `acc.clone()` if an independent copy is intended.
   - Overlapping places are rejected too: a record and its field (`f(p, p.x)`), or two elements whose indexes may be equal (`swap(xs[i], xs[j])`). Different fields are allowed even if the indexes may be equal (`swap(ps[i].x, ps[j].y)`).
   - The same variable can fill a `mut` argument and an ordinary one (`f(xs, xs)`). The ordinary argument keeps the value it had when it was evaluated and does not observe updates made during the call.
4. **Independent values (copy-on-write):** Assigning, passing or storing a value (`let b = a`, an argument, a field, an element, `Some(a)`) shares one object and copies nothing. An in-place update reaches only the binding it names. In-place updates are:
   - field and element assignments, compound and nested ones included (`o.inner.items[i] += 1`);
   - `push`;
   - `Pool` `insert`/`set`/`remove`/`clear`;
   - updates through a `mut` parameter.

   Each record, tuple, list or pool on the update's path that another binding also holds is copied first. The copy is one level deep: its children gain a reference. Then the copy is updated. A value no other binding holds is updated in place with no copy (Perceus/FBIP). Strings are immutable. Every target behaves the same: JIT, native executables and WebAssembly.
5. **No pointer cycles:** A value holds values, never references to bindings. `a.next = Some(a)` stores the value `a` had before the assignment: `Some(a)` holds that value, so the update copies `a` first. The result is a chain of two nodes, not a loop. Every object graph is acyclic, and reference counting reclaims it completely. Model cyclic graphs with `std.arena.Pool<T>` and value handles `Id<T>`.
6. **Closures:** A closure passed inline to a collection adapter runs during the call and can read and update the enclosing function's locals. Inline `std.par` closures must be pure. A first-class closure can be stored, passed or returned. `return` and `?` in it leave the closure, not the enclosing function, and its result type comes from its returns and last value; the same holds for an `async` block. It captures a snapshot of each immutable binding when created, sharing heap values through Perceus; records, enums, tuples, optionals, results and lists of them are released with the closure. It cannot capture a `mut` binding or a scope capability, or use `await` (`E4017`). Copy-on-write preserves previously captured snapshots and prevents an update from forming an ownership cycle.
7. **Foreign boundary:** A native `py.Object` wrapper owns one Python reference. Its last Perceus release calls `Py_DecRef` with the GIL held. C handles are released with `defer ffi { ... }`. A value crossing the boundary is either a copy or a borrow pinned for the call or view. Updating a pinned value copies it first.
8. **Scope-bound values (`E6010`, `E2044`):** `ffi.View<T>`, `ffi.PinGuard<T>`, `TaskHandle<T>` and `TaskScope` are valid only as plain locals and parameters. None of them can be stored in an optional, `Result`, tuple, record, enum, list, map, pool or generic value, at any nesting depth, whether or not the value would leave its scope. `check` rejects such a type in a parameter, binding, field, enum payload or return type and at the construction that stores the value (`Some(h)`, `[h]`, `(v, 1)`, `wrap(v)`), including generic code instantiated with it (`Holder<TaskHandle<i64>>`). FFI types report `E6010` and task types `E2044`. This is a language rule, not a backend limit, so every target reports it the same way. The parameter and return types of a function type follow the same rule: `fn() -> [TaskHandle<i64>]` is rejected, and `fn(TaskScope) -> i64` is not. A handle's own type argument is not storage: `TaskHandle<i64?>` is a task whose result is optional. `ffi.Ptr<T>?` and `Id<T>?` are ordinary values. A `ffi.PinGuard<T>` returned by itself moves to the caller.

Maps accept `i64`, `bool`, and `str` keys. Duplicate literal keys keep their last value. `m[key]` reads a value and traps when the key is absent. `m.contains(key)` returns whether the key exists without cloning its value; an empty map therefore returns `false` for every key. `m.get(key)` returns an owned `Some(value)` when present and `none` when absent, without trapping; for optional value types (including `Id<T>?`), a missing key returns `none` while a present key storing `none` returns `Some(none)`. `m.remove(key)` requires a mutable map, removes the entry using copy-on-write, and moves its value into `Some(value)` without cloning; an absent key leaves the map unchanged and returns `none`. `m.keys()` returns an owned list of keys with no order guarantee; sort the list when deterministic order is needed. `for (key, value) in map` evaluates the source once and visits each entry in its retained snapshot exactly once. Its visit order is unspecified. Mutating the source binding uses copy-on-write and does not change the entries visited by that loop. Assignment to a mutable map entry inserts or replaces the value using copy-on-write. `m.len` counts entries.

---

## 4. Error Handling & Null Safety

- **No exceptions:** `try`, `catch`, `throw`, `finally` do not exist.
- **`?` propagation:** Unwraps `Ok(v)` / `Some(v)` or returns `Err(e)` / `none` immediately.
- **`??` coalescing:** `let port = opt_port ?? 8080`
- **Exhaustive `match`:** All enum variants (or `_`) must be handled. `E4012` names each missing case down to nested patterns, e.g. `Some(Ev.Key(_))`.

```avocet fragment=read_port
pub fn read_port(path: str) -> Result<i64, AppError> {
    let raw = std.fs.read_text(path).map_err(|_| AppError.Io)?
    let cfg = std.json.decode<Config>(raw).map_err(|e| AppError.Parse(e.msg))?
    return Ok(cfg.port)
}
```

---

### Arithmetic, Bitwise Operations, and Numeric Methods

The rules in this section are the language contract for checked integer arithmetic, bitwise operators, shifts, and numeric methods. Scalar floating-point comparisons follow [RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md); structural equality recursively applies them under [RFC-0019](../rfcs/0019-structural-value-comparison.md).

## 5. Contracts & Inline Tests

- `requires <expr>`: Precondition proven by caller (also used by MLIR to eliminate bounds checks).
- `ensures <expr>`: Postcondition. Reference entry values with `old(expr)` and return value with `result`. `old` is an error (`E1027`) anywhere else.
- Contract clauses, including expressions inside `old`, may call only pure built-in operations and contract-callable functions. They may not use `await` or mutate parameters or `result`; an inline closure passed to a built-in follows the same rules. Other expression forms are unrestricted. A violation is `E4030` at the call or `await`, with the reason's location when available.
- A contract-callable function has one statically known body, is synchronous, has no `mut` parameter or `mut self`, and has no side effect or user-defined function call in its body, contracts, or applicable default arguments. This includes recursive calls. Function values, stored closures, generic trait methods and C or Python functions do not qualify; concrete trait implementation methods can qualify. Generic functions are classified at their declaration. Local mutation, allocation, traps and nontermination are not side effects. I/O, environment and filesystem access, time, sleep, processes, FFI, task creation, `std.par` execution and Pool construction are side effects. Compiler-generated structural comparisons are not user-defined calls.
- The pure built-ins are operators, conversions, the methods of `str`, numbers, `[T]`, `{K: V}`, `Pool<T>` and `Duration` that do not change their receiver, `Instant.plus` and `since`, `std.time.ns`, `us`, `ms`, `sec` and `secs_f64`, and the functions of `std.math`, `std.path`, `std.json`, `std.url` and `std.mime`. Methods that change their receiver may be used only on a local variable of a called function. Every other library function is rejected, including `Pool.new`, `Pool.with_capacity`, `time.now` and `Instant.elapsed`.
- A method that implements a trait method inherits the trait method's `requires` and `ensures`, for direct calls and for calls through the trait. Names in an inherited clause mean what they mean in the trait's module, and parameters correspond by position. The method may add `ensures` clauses, which are checked after the inherited ones; a `requires` clause in a trait implementation is `E4032`, whether or not the trait has one.
- Contract clauses run in Debug and Release with the same evaluation order, short circuiting and traps as function bodies. False `requires` and `ensures` raise `E3012` and `E3013` respectively; a trap during evaluation retains its own code. Temporary values are released after the check. A map's unspecified key order remains unspecified in a contract.
- Operands are evaluated once, from left to right, before the operation uses them: both sides of a binary operator, a receiver and its arguments, the parts of a literal or interpolated string, range bounds, and the value of a `match`. Each keeps the value it had when it was evaluated, even if a later operand changes the variable it came from: with `n = 1`, `n < bump(n)` compares `1` with the result of `bump`. A `mut` argument or receiver names the variable itself. `and`, `or`, and `??` evaluate the right operand only when it is needed. When an operand traps, neither the later operands nor the operation run.
- A compound assignment such as `target += value` locates its target (receivers and indexes, left to right), reads the old value, evaluates the right side, applies the operator, and stores the result, each once. The old value stays as read even if the right side changes the target: with `n = 1`, both `n += bump(n)` and `n = n + bump(n)` add `1` and the result of `bump`. A trap while locating or reading the target skips the right side, and a trap in the operator stores nothing.
- An assignment to a field or element, and a call that updates its receiver, change only that part. `m["a"].n = f(m)`, `m["a"].n += f(m)` and `m["a"].xs.push(f(m))` keep whatever else `f` changed in the entry, as they do for a list element. Bounds and keys are checked when the part is stored, after the right side or the arguments have run, and a compound assignment also checks them when it reads the old value. If the right side removed the key, storing a part of the entry (`m["a"].n`) traps with `E3099`, while storing the entry itself (`m["a"] += f(m)`) inserts it again, as a plain assignment does.
- List reads and writes evaluate the receiver and index once in order and require `0 <= i < xs.len()`. A write then evaluates its RHS once. A violation established by the front end is a compile error; otherwise the access traps with `E3023` (`index_out_of_bounds`) before loading or storing an element. Reads and writes provide the same diagnostic code, index, length, and original bracket location. Only proven safe checks may be eliminated. `xs.get(i)` returns `Some(value)` in range and `none` otherwise, including for negative indices. This rule does not change slices or map lookups.
- `invariant <expr>`: A condition over the fields of the struct, written with their names and without `self`. It follows the rules of contract clauses above (`E4030`) and is evaluated like them; `old` and `result` are not available. It is checked when a program constructs the struct and after each change of a field that it reads: an assignment to the field or a part of it, a call that updates the field as its receiver (`b.items.push(x)`), and a call that takes the field or a part of it as a `mut` argument. A change inside a nested record, a list element or a map entry also checks the invariants of every record that contains it. Calls and returns that change nothing are not checked again, except that a component checks the records that its host passes in. A violation raises `E3014`.
- Integer `+`, `-`, `*`, `/`, `%` and corresponding compound assignments, plus unary negation for signed integers, raise `E3021` (`integer_overflow`) when the mathematical result is outside the declared type's range, for every supported signed and unsigned width. Any integer-to-integer conversion (including `u64(x)` from a signed integer and `i64(x)` or narrower integer conversions from `u64`) raises `E3021` when the source value does not fit the destination type's range. Converting `u64` to `f32` or `f64` performs unsigned 64-bit IEEE 754 round-to-nearest-even conversion (so `f64(18446744073709551615)` is `18446744073709551616.0`). Converting `f32` or `f64` to an integer truncates toward zero and raises `E3021` for NaN, infinities, and values whose truncated result is outside the destination type's range. A conversion to `i64` accepts `[-2^63, 2^63)` and one to `u64` accepts `[0.0, 2^64)`: `u64(-0.0)` is `0`, and any value below `0.0` raises `E3021`. Dividing the signed minimum by `-1` raises `E3021`; its remainder with `-1` is `0`. Division and remainder by zero raise `E3020`. `Duration` and `Instant` hold signed 64-bit nanoseconds, and `+`, `-`, `+=`, `-=`, `mul`, `abs`, `plus`, `since`, `elapsed`, `time.sec`, `time.ms` and `time.us` raise `E3021` when the result is outside that range. `time.secs_f64` saturates instead, and NaN gives `0`. `Duration.div(k)` divides the nanoseconds by any `i64` value under the same rules: the quotient truncates toward zero, `k = 0` raises `E3020`, and the least duration divided by `-1` raises `E3021`.
- Integer bitwise `~`, `&`, `^`, `|`, `<<`, and `>>` operate at the left operand's declared width. `>>` is arithmetic for signed values and logical for unsigned values. Shift counts accept any integer type and are evaluated once; a negative count or one greater than or equal to the left operand's width traps with `E3024` (`invalid_shift_count`) before shifting. The diagnostic includes operand type, width, count type and value, and points to the shift operator. Their compound assignments follow the same checks. Binary operators are left associative; shifts bind less tightly than addition and subtraction (`1 + 2 << 3` is `24`), bitwise `&`, `^`, and `|` bind successively less tightly than shifts, and all three bind tighter than comparisons. Unary `~` binds with unary `-` and `not`.
- Numeric methods are `to_str`, `abs`, `min`, `max`, and `clamp`; only `f32` and `f64` support `to_fixed` and `sqrt`. `std.math.sqrt(x)` and `x.sqrt()` accept `f32` or `f64`, evaluate the operand once, and return the square root in the same type using IEEE 754 round-to-nearest ties-to-even. Negative finite values and negative infinity produce NaN; positive infinity and either signed zero are preserved, and NaN produces NaN. NaN payload and sign are not specified. Floating `abs` maps either zero to positive zero. Floating `min` and `max` propagate NaN; when both operands are zero, `min` returns negative zero and `max` returns positive zero regardless of operand order. `clamp(lo, hi)` evaluates receiver, `lo`, and `hi` once in that order; its bounds must be non-NaN and satisfy `lo <= hi`, otherwise it traps with `E3025` (`invalid_clamp_bounds`). A NaN receiver is returned after valid bounds are checked.
- The same integer checks apply when evaluating module and local `const` initializers, including invalid shift counts. Invalid `clamp` bounds in a constant initializer are reported as `E3025` at compile time; valid bounds use the same clamping and NaN receiver rules as runtime evaluation. The compiler reports the failing operator or call location.
  These checks apply to every signed and unsigned integer width and to module and local `const` initializers. The compiler must preserve them in native and WebAssembly code, including when lowering or optimizing an expression; a backend without checked arithmetic support rejects the affected code instead of wrapping silently.
- Numeric scalar comparisons use the IEEE 754 rules specified by [RFC-0022](../rfcs/0022-unified-numeric-operations-and-arithmetic-semantics.md): `NaN != NaN`, `+0.0 == -0.0`, and any ordered comparison involving NaN is false. Structural equality (`==`, `!=`) applies recursively to records, tuples, enums (when every variant's payload is comparable), optionals, `Result`, lists, maps, and direct self-recursive records (`T?` fields, compared without native stack growth), as specified by [RFC-0019](../rfcs/0019-structural-value-comparison.md). List equality compares lengths and then elements in index order; record and tuple equality follow declaration order; enum, optional, and `Result` equality compare tags and then only the active payload without observing inactive payload or padding bytes; map equality compares sizes, key presence (distinguishing an absent key from a stored `none`), and values regardless of insertion or iteration order. Comparisons borrow their operands without mutating, cloning, or splitting COW storage. A composite containing NaN is unequal to itself even when both operands share an object, address, or COW storage; `!=` is the complement of `==`, and a compiler may elide comparison only after proving semantic equality for the relevant type and values. Generic equality is validated when specialized to concrete type arguments (`E4001` for incomparable types such as function/closure values or mutually recursive types); composite ordered comparisons (`<`, `<=`, `>`, `>=`) are not supported. Comparing an optional with `none` (`x == none`, `none == x`, and `!=`) inspects only presence and does not require the payload type to support equality. Comparing `Result` expressions infers `Result<T, E>` from both operands (`Ok(1) == Err("e")` and `Err("e") == Ok(1)` compare as `Result<i64, str>`); when only one variant appears on both sides with no expected type (`Ok(a) == Ok(b)` or `Err(a) == Err(b)`), the unreachable opposite payload defaults to `()`. So does the content of a `none` or `[]` that both sides leave open (`Ok(none) == Ok(none)`).
- C calling a retained callback after its `release()` raises `E3022` (`callback_released`) (§7.1).
- `test "<name>" { ... }`: Co-located unit tests using `assert <expr>`. A test that does not compile (an error inside its block, or a construct code generation does not support) fails alone with its diagnostic; the other tests still run. An error outside every test stops the run.

```avocet
pub fn withdraw(balance: mut i64, amount: i64) -> i64
    requires amount > 0
    requires balance >= amount
    ensures  balance == old(balance) - amount
    ensures  result == balance
{
    balance -= amount
    return balance
}

test "withdraw updates balance" {
    let mut b = 1000
    assert withdraw(b, 400) == 600
    assert b == 600
}
```

---

## 6. Concurrency, Resource Cleanup & Heterogeneous Parallelism

### 6.1. Structured Concurrency & `defer`

The native backend generates a coroutine frame for every type that a synchronous native function supports, including `u64`, floats, maps, function values and `Id<T>`. An async function can take `mut` parameters. The caller waits for the call, so the exclusivity rules (`E2041`, `E2042`) are those of a synchronous call, and the argument holds the final value when the call ends, also when the callee returns an error or is cancelled while suspended. `await f()` drives the callee's poll loop on the calling thread and ends the calling task there if the task was cancelled. `task.sleep_ms(n)` suspends the frame for a positive duration, and `task.is_cancelled()` reads the current task token. Native task calls accept inline closures with immutable captures and support non-suspending `defer` bodies. A task can capture numbers, `bool`, `str`, and records, tuples, optionals, `Result` values, enums and lists of these. Maps, pools, function values, Python objects and values that contain them cannot cross a task boundary, and neither can a bare `Id<T>` (`E4017`). A task body cannot return a bare `Id<T>` to `await` or `task.timeout`. `check` reports `E4017` for unsupported native types and operations.

- **Every async call is awaited (`E4029`).** Calling an `async fn`, an async function of the standard library, `task.scope` or `task.timeout` without `await` is an error, and an async function cannot be used as a value. A cancelled task does not run the call's body, so without `await` there would be no result to read. A synchronous function cannot call an async function: declare it `async`, including `main`. A trait method and its implementation are both `async` or both not (`E4001`).
- The only call without the keyword is the whole body of a task closure: in `s.spawn(|| f(x))`, `task.scope(|s| f(s))` and `task.timeout(ms, || f(x))` the task awaits `f(x)`.
- `await` is allowed in an `async fn`, an `async { }` block and a `test` block (`E4018` elsewhere). A `test` block and a WebAssembly component run outside a task, so nothing cancels their `await`.
- Spawn async tasks **only** inside `task.scope(|s| ...)`. A function called there can take the scope as a parameter and spawn in it (`fn start(s: TaskScope)`), and an inner scope can use the outer one; the tasks belong to the scope they were spawned in. A `TaskHandle<T>` or `TaskScope` cannot be returned from a function or closure, nor assigned to a `mut` parameter or a variable outside the scope (`E2044`). Orphan tasks escaping a scope are rejected at compile time (`E2044`). `TaskHandle<T>` and `TaskScope` are plain locals and parameters only; storing one in an optional, collection or other value is `E2044` ([§3 rule 8](#3-memory-model--aliasing-rules-mvs--perceus)).
- Objects crossing an `s.spawn(...)` boundary are automatically promoted from non-atomic (`kind=00`) to atomic (`kind=01`) RC.
- `s.cancel()` requests cancellation of all children. A child's `Err` also requests cancellation of its siblings. Scope exit cancels outstanding tasks and waits for their cleanup. Cancellation is cooperative at suspension points.
- `defer <expr|block>` runs in LIFO order on scope exit (normal return, `?` error propagation, or task cancellation).
- `task.timeout(ms, || ...)` cancels and joins its callback on expiry. Native fallible callbacks use `str` or an enum with a `Timeout(str)` variant as their error type.
- `std.fs.read_text_async(path)` and `std.fs.write_text_async(path, text)` perform blocking filesystem operations on the native worker pool and preserve the corresponding synchronous functions' `Result` types. WASI builds diagnose both async entry points as unavailable.
- Native `std.net` provides asynchronous TCP/TLS `connect`, `connect_tls`, `accept`, `read`, and `write`, plus `listen`, `listen_tls`, and `address`; fallible calls return `Result<_, str>`. Native `std.http` provides HTTP/1.1 and HTTP/2 client/server APIs: `get_text`, `request(method, url, body)`, `request_with_options`, and binary `request_bytes` variants; server calls include `listen`, `listen_tls`, `accept`, `address`, request accessors `method`, `target`, `protocol`, `headers`, `body`, `body_bytes`, and `respond` variants. Text requests return `(status, body)`; binary requests return `Result<(i64, [(str, str)], [u8]), str>`. The options forms accept a CA file and an HTTP/2 prior-knowledge flag. Invalid UTF-8 in `body` is an error; `body_bytes` preserves raw bytes. Socket waits participate in task cancellation. These native networking APIs are unavailable on WebAssembly targets without native networking support.

```avocet
pub async fn fetch_pair(u1: str, u2: str) -> Result<(str, str), str> {
    return await task.scope(|s| async {
        let t1 = s.spawn(|| std.http.get_text(u1))
        let t2 = s.spawn(|| std.http.get_text(u2))
        return Ok((await t1?, await t2?))
    })
}
```

### 6.2. MLIR Data Parallelism (`std.par`) — CPU SIMD & GPU Offload

Use `std.par` (`map`, `zip_map`, `reduce`) for compute kernels. The MLIR backend lowers these to CPU SIMD (AVX/NEON) or GPU kernels.

- **GPU Kernel Safety Rule (`E5010: dynamic_rc_in_kernel`):** Closures passed to `std.par.*` must remain pure and allocation-free (no dynamic heap RC or string formatting).
  - **Allowed:** numeric list elements, captured scalars, scalar arithmetic, and calls to functions that follow the same rules. A generic function follows them for the type arguments of the call. Loops, `mut` variables, `match` and contracts are allowed; a kernel that uses them, in its body or in a called function, runs as an ordinary loop on the CPU, without SIMD or GPU code.
  - **Rejected:** strings, list/map/struct/tuple/closure/`Some`/`Ok` construction, captured heap values, `print` or `println`, C/Python calls, closure calls, and nested `std.par`.
  - **Fix for captured heap reads:** read the scalar on the host first (`let g_scale = g.scale`); the `E5010` patch does this automatically.
- **GPU Outlining:** `avocet emit-mlir --gpu` moves element-wise kernels into a `gpu.module` and emits:
  - NVIDIA PTX (`--emit-ptx`, `--emit-nvvm`);
  - SPIR-V for Vulkan/WebGPU (`--emit-spirv`);
  - Metal (`--emit-msl`; no `f64`).

  CPU SIMD and GPU scale-add and affine maps round multiplication and addition separately. Reductions can accumulate in a different order from a scalar loop. Kernels without a GPU lowering stay on CPU.
- **Pair with `requires`:** Add length-equality preconditions so MLIR eliminates inner loop bounds checks.

```avocet
pub fn scale_add(a: [f32], b: [f32], alpha: f32) -> [f32]
    requires a.len == b.len
{
    return std.par.zip_map(a, b, |x, y| alpha * x + y)
}
```

---

- **Native fat binary.** `avocet build --fat <file-or-project>` embeds the outlined PTX, SPIR-V, and available MSL alongside the CPU program. `avocet run --fat` builds and runs it. The HAL can route eligible element-wise kernels to a GPU at 64 KiB of input and output on discrete devices or 16 KiB on unified devices. Driver errors and GPU OOM fall back to CPU execution. Set `AVOCET_BACKEND=cpu` to use the CPU directly. `--strict-gpu` attempts eligible, nonempty kernels regardless of size and reports dispatch failure with exit status `102`.

### Current backend limitations

For the native host target, `check`, `run`, and `build` report `E4017` for unsupported map and closure layouts, mutable closure captures, and unsupported async execution constructs. Map values support concrete types whose storage and release the native backends can describe: scalars of any width, strings, native records and tuples, enums, optionals, results, lists of scalars, strings, callables, records, tagged values, and scalar or string lists, native maps, callable values, runtime handles, and 128-bit `Id<T>` values. Optional, `Result` and enum boxes support payloads up to two words (including `Id<T>??`, `Result<Id<T>, E>`, and enums that hold an `Id<T>`), and unsupported values are reported with the structural reason. Closures can capture every type that can be a map value. The `E4017` message names the unsupported value or operation, points at it and names the target. The `wasm32-wasip2` target supports function values inside the guest. Its `check` and `build` report `E4017` for unsupported callable layouts and for function values in public WIT signatures. See the [target support table](../reference/target-support.md#언어-기능). Native code generation supports Map iteration for the supported Map layouts. Collection adapters accept every function value and evaluate it once, after the receiver. Inline `std.par` kernels support their documented lambda forms. `await` outside an async function or block is `E4018`. Core WebAssembly supports scalar function exports. Unsupported target operations fail the build, and `avocet check --target wasm32-wasip2` diagnoses them before build with `E4017`.

For the native host, `check`, `run` and `build` perform ownership-aware CFG selection for all concrete functions, methods and test bodies. A rejected body is an `E4017` error regardless of `AVOCET_STRICT_ALLOC_AUDIT`. The ownership-aware path supports `u64` locals, parameters, and return values alongside heap values.

## 7. Zero-Cost C & Python FFI

### 7.1. C FFI (`use c`)

Import C headers directly—no manual `extern "C"` wrappers required.

- Wrap raw C calls in `ffi { ... }`. Avocet automatically pins passed buffers (`flags.pinned = 1`) for the duration of the call.
- **Null check mandatory (`E6022`):** C pointers map to `ffi.Ptr<T>?`. Unwrap with `?` or `??`.
- **Non-escaping views (`E6010`):** Foreign memory wrapped in `ffi.View<T>` cannot be stored in structs or returned. Call `.to_owned()` to copy into Avocet heap memory. Neither `ffi.View<T>` nor `ffi.PinGuard<T>` can be stored in an optional, `Result`, tuple, collection or other value (`E6010`, [§3 rule 8](#3-memory-model--aliasing-rules-mvs--perceus)); `ffi.Ptr<T>?` can.
- **Callbacks (Week 92, FFI-7):** a function pointer parameter takes an Avocet function value (a function, lambda or other function value) if the API passes a `void *` user data with it. The API's user data is the `void *` parameter right after the callback, otherwise the one right before; Avocet fills it, so it is not an argument. A callback without one is `E4001`.
  - The callback receives the user data in its first parameter if that is a `void *`, otherwise in its last. If both are `void *`, `check` reports `E4001` and asks for the position: `ffi.callback(f, user_data: N)`, where `N` counts the callback's C parameters from 0.
  - The Avocet type of the callback is its other parameters and its return: C integers except `uint64_t`/`size_t`, `bool`, `float`, `double` and pointers (`ffi.Ptr<T>?`); `void` returns `()`. `int32_t (*)(void *ud, int32_t x)` takes a `fn(i32) -> i32`. Another parameter type is `E4001`, naming it. `avocet_query_symbol` shows this type.
  - A function value passed directly is a synchronous callback. C calls it on the calling thread before it returns and must not keep it. Captured strings and lists stay pinned during the call.
  - Pass `none` for an optional callback; C receives `NULL` for it and its user data.
  - The target of a callback must compile on the native path (`E4017` otherwise).
- **Retained callbacks (Week 92, FFI-8, D3):** `let cb = ffi.callback(f)` returns an `ffi.Callback<F>` that owns `f`, for an API that keeps the callback (an event handler). Release it with `defer cb.release()` (`W6030` otherwise); passing it to C does not hand over the release. `ffi.callback(f, user_data: N)` written inline as a C argument is synchronous and needs no release.
  - C receives a handle (a slot and generation in a runtime table) as the user data, not the function itself. After `release()`, a call from C traps with `E3022` (`callback_released`), pointing at the `ffi.callback` that created it. Releasing twice does nothing.
  - A retained callback runs only on the thread that created it. A call on that thread runs at once. A call from another C thread copies its arguments into the creating thread's queue; `ffi.poll_callbacks()` runs the queued calls in arrival order and returns how many it ran (`i64`). `release()` first runs the calls queued for that callback.
  - A void callback called from another thread returns to C at once. A callback that returns a value blocks the calling C thread until the creating thread polls and the result is ready. If the creating thread waits for that C thread (joins it, or waits on a lock it holds) without polling, or has exited, both threads deadlock.
  - A trap inside a callback does not unwind through C frames. A built program reports it and exits with code 101 at once. Under `test`, the callback returns zero to C, and the trap is reported once the C function returns to Avocet.
  - Limits: callbacks cannot take or return structs by value or `uint64_t`/`size_t`. Since Week 95, a Release build compiles the functions that create, pass, poll or release callbacks with LLVM.
- **Python callbacks:** Python accepts ordinary converted arguments and does not receive an owning reference to an Avocet closure.
- **Resource cleanup (`W6030`):** Always pair C handle creators (`*_open`, `*_create`, `malloc`) with `defer ffi { ... }`.
- **Async/long-lived C pointers:** Use `let guard = ffi.pin(buf)` (`ffi.PinGuard<T>`) when C retains a pointer past the call boundary. Release it with `defer guard.release()` (`W6030` otherwise).
- **Pinning rules (RFC-0004):** (1) arguments of a foreign call are pinned for the call and their `drop` is delayed until after it; (2) a pinned object is never FBIP-reused or freed in place and is freed at the final unpin; bytes whose address is exposed to foreign code (strings, list buffers) never change in place — a re-entrant mutation copies them first (CoW) and the old buffer is freed at the final unpin; records and tuples are copied the same way, while maps and pools, opaque objects whose address is never exposed, are updated in place; (3) `ffi.View<T>` is second-class (no struct field, return, or `Ok`/`Some` payload); (4) `ffi.pin` guards outlive the call until `release()`.
- **Shallow pinning:** A pin preserves the pinned object's own address and bytes, nothing more. When Avocet updates a pinned record, tuple or list, the copy takes over its children (field values, list elements), so a child reference left in the pinned original can become invalid before the pin is released. Hence an address that foreign code reads or writes only ever points at bytes that hold no Avocet-owned references: today the bytes of a `str` and the element buffer of a C scalar list. Pinning a record, tuple, enum, optional box, map or pool with `ffi.pin` keeps it from being freed until the pin is released, but never exposes its address.
- **Diverging `return` expression:** `return [expr]` may appear where a value is expected, e.g. `let p = ffi { c.getenv(k.as_c_str()) } ?? return none` — the `E6022` auto-patch emits exactly this guard.
- **Header projection (Week 42):** `use c` scans prototypes, `typedef` chains, integer `#define`s / enumerators (`sqlite.SQLITE_ROW` folds to an `i32` literal) and `c_layout` structs (`p.field` reads a scalar or pointer field through `ffi.Ptr<S>`; pointer fields are `ffi.Ptr<T>?`). `long` / `size_t` and predefined platform, architecture, and C-standard macros follow the build target, including `check --target` and `build --target`; `__cplusplus` is not predefined. Header files share macro state in include order, including `#undef`, include guards, and `#pragma once`. The scanner evaluates `#if`, `#ifdef`, `#ifndef`, `#elif`, `#elifdef`, `#elifndef`, `#else`, and `#endif`; integer expressions follow C precedence, short-circuit evaluation, the `intmax_t` / `uintmax_t` preprocessing conversions, and division-by-zero behavior, and undefined identifiers normally evaluate to zero. After a missing include, an identifier that may have come from it is indeterminate, but macros that identify the compiler or target, such as `_WIN32` and `__linux__`, stay known; `#ifndef` remains usable for include guards and defaults. Missing standard integer headers use target values, and a missing `stdbool.h`, `stdalign.h`, `stdnoreturn.h`, or `iso646.h` defines its C17 macros. `__has_include` is true for a found or standard C header and indeterminate for another missing header; supported `__has_attribute` queries are condition operators. Compiler-version values are bounded rather than guessed, and a comparison is decided only when its outcome is the same throughout the range. If a condition cannot be evaluated, each feasible branch (including no branch when there is no `#else`) is scanned from a copy of the state. The header is rejected with `E4002` and the source file, line, and condition when declaration tokens, macro state, or include-visit state differ; identical outcomes are merged. Simple function-like macro invocations in conditions expand with argument substitution and rescanning, while `#`, `##`, variadic macros, uncertain forms, and complete system-preprocessor behavior are not supported. Pass `none` for an optional C pointer argument (`NULL`).
- **C preprocessing details:** C17 trigraph replacement (skipped for MSVC targets) precedes line splicing, comment replacement, and directive recognition; `%:` is a directive marker. Empty object-like macros expand to an empty token sequence, and syntax errors after expansion remain indeterminate. Dynamic built-in macros (`__DATE__`, `__TIME__`, `__FILE__`, `__LINE__`, `__TIMESTAMP__`, `__COUNTER__`, `__INCLUDE_LEVEL__`, `__BASE_FILE__`, `__FILE_NAME__`) are defined with unknown values and honor `#undef` and redefinition. Integer conditions use the target's character constant representation. Macros that vary across common build options (optimization, PIC, exceptions, ISA, macOS deployment target) or supported Clang and MSVC releases remain indeterminate, while options that invert the target's default extension mode do not make target defaults indeterminate. Macro expansion can produce `defined`, as in clang. Unsupported character constants and expressions remain indeterminate.
- **Codegen & linking:** calls use the platform C ABI with no generated wrapper. `ffi.Ptr<T>?` is a raw pointer (`0` = `none`); `s.as_c_str()` is zero-copy (strings are NUL-terminated; literals point into static data). C libraries, header lookup, target-specific paths, transitive settings and CLI overrides follow the `[native]` manifest rules above. Calling a variadic C function is `E4001` in `check`. So is calling a C++ declaration (inside a `namespace` or `extern "C++"`, a template, or a function with a reference parameter); call it through an `extern "C"` wrapper.
- **Lists (Week 91, D4):** a parameter that points to a C scalar (`bool`, a `char`-sized or wider integer, `float`, `double`) takes an Avocet list of exactly the matching element type. `const int32_t *` projects to `[i32]`, and `int32_t *` projects to `mut [i32]`, written like an Avocet `mut` parameter. A `mut [T]` argument follows the `mut` parameter rules:
  - Only a `let mut` local can be passed (`E2042`).
  - The same variable cannot fill two `mut` arguments (`E2041`).
  - The list is made unique (CoW) before the call, so other references keep their old values. Passing the same variable to both a read-only argument and a `mut` argument in one call also copies the list once so the read-only argument keeps its old value.

  The list is pinned for the call, and C receives a pointer to its elements without a copy. C may read elements within the length and, for `mut [T]`, write them, but it cannot resize the list. The caller passes the length through the API's own length parameter. Other rules:
  - A wrong element type (`[i64]` for `const int32_t *`) is `E4001`.
  - An empty list passes a non-null pointer that C must not dereference.
  - Plain `char *` remains a C string (`s.as_c_str()`) and also accepts `[i8]`/`[u8]`.
  - `void *` accepts a list of any C scalar.
  - Lists store `i8`/`u8`/`bool`, `i16`/`u16` and `i32`/`u32`/`f32` elements at their natural size (1, 2 and 4 bytes).
  - To keep a buffer past the call, pin it with `ffi.pin`. A later Avocet update then copies the list, and C keeps the pinned buffer.
- **Structs by value (Week 91):** a `c_layout` struct can be passed to and returned from C by value if its fields are C scalars, pointers, or nested structs of the same kind. It is built with a struct literal of its projected name (`fd.Vec2i { x: 1, y: 2 }`), and its fields are read like record fields; pointer fields are `ffi.Ptr<T>?`. Calls follow each platform's aggregate rules:

  | Platform | Rules |
  | :--- | :--- |
  | Windows x64 | 1-, 2-, 4- and 8-byte structs go in a register; other structs go by reference to a copy. Larger returns come back through a hidden pointer. |
  | System V x86-64 | Eightbyte INTEGER/SSE classification. A struct goes in memory if it is over 16 bytes or registers run out. |
  | AArch64 AAPCS64 | Homogeneous float aggregates go in `v` registers and other structs up to 16 bytes in `x` registers; larger structs go by reference. Larger returns come back through `x8`. |

  A struct with a bitfield, a union member, a fixed-length array or a function pointer field, or an opaque struct, cannot be constructed (`E4002`) or passed by value (`E4001`), and the diagnostic names the field. Since Week 95, a Release build compiles the functions that pass C scalars and lists to C with LLVM. Since Week 96, it also compiles the functions that pass or return structs by value or hold `ffi.Ptr` values with LLVM. Both backends apply the rules in the table above from one shared implementation (`avocet-abi`), so Debug and Release builds pass a struct the same way. Since Week 97, so are the functions that hold `ffi.View` or `ffi.PinGuard` values.
- **MCP:** `avocet_query_symbol("c:sqlite3.h:sqlite3_open")` returns the C prototype, the projected Avocet signature (lists, structs and callbacks included, without the hidden user-data parameter), nullability, and the paired `defer` release. A variadic function carries an `unsupported` reason, and a C++ declaration answers as `cpp_function` with its reason. `c::sqlite3.h::sqlite3_open` (and `py::numpy::mean`) is accepted as the same query.

```avocet fragment=sqlite
use c "sqlite3.h" as sqlite

pub fn sqlite_ver(path: str) -> Result<str, DbError> {
    let mut db: ffi.Ptr<sqlite.sqlite3>? = none
    let rc = ffi { sqlite.sqlite3_open(path.as_c_str(), ffi.addr_of(db)) }
    let handle = db ?? return Err(DbError.OpenFailed(rc))
    defer ffi { sqlite.sqlite3_close(handle) }

    let raw = ffi { sqlite.sqlite3_libversion() } ?? return Err(DbError.Unknown)
    return Ok(ffi.c_str_view(raw).to_owned())
}
```

### 7.2. Python FFI (`use py`)

Calls CPython in-process via C-API. All Python exceptions map to `Result<T, PyError>` (propagate with `?`).

- **CPU buffers.** `py.as_buffer(data)?` exports a read-only, zero-copy PEP 3118 view of a numeric or boolean list. `py.as_writable_buffer(data)?` exports a contiguous writable snapshot with each element stored at the width of its original type. Python can retain and modify the snapshot independently of the Avocet list. Both functions return `Result<py.Object, PyError>`. [Writable buffer example](../../examples/ffi/writable_buffer.avo)
- **DLPack and tensors.** `py.to_dlpack(data)?` creates a DLPack object backed by owned CPU storage copied from a numeric list. `py.from_dlpack(value)?` imports a one-shot provider sharing the original CPU or CUDA storage; `py.dlpack_to_list(value)?` copies a supported dense one-dimensional tensor into a host list. `std.tensor.from_list<T>(values, shape) -> Result<Tensor<T>, str>` creates a shaped tensor and `std.tensor.from_dlpack<T>(value) -> Result<Tensor<T>, PyError>` imports a DLPack object as `Tensor<T>`. `Tensor<T>` exposes `shape`, `device_type`, `device_id`, `to_list`, `to_cpu`, `to_cuda(ordinal)`, `add(rhs)`, `matmul(rhs)`, and `to_dlpack`; fallible operations return `Result`. `add` requires compatible shapes and element types; `matmul` requires compatible matrix dimensions. CUDA placement is explicit, and DLPack exchange preserves the underlying device allocation where supported.
- **Thread Isolation:** Never send raw `py.Object` directly across `task.scope` `spawn` boundaries; convert to Avocet value types or wrap with `py.Shared<T>`.
- **Stub typing (Week 43):** `use py "m"` reads the module's `.pyi` stubs: next to the file, `-I` dirs, `AVOCET_PY_STUB_PATH`, then the host interpreter's `sys.path`, so packages that ship stubs (NumPy) work as installed. Overloads, PEP 695 generics and re-exports (`from numpy._core.fromnumeric import mean`) are followed. Every call and attribute read (`math.pi?`) returns `Result<T, PyError>`. `T` comes from the stub (`float` → `f64`, `int` → `i64`, `bool`, `str`, `None` → `()`, `list[float]` → `[f64]`); when the stub gives no single type, the context picks it (`let m: f32 = np.mean(a)?`); otherwise it is `py.Object`. Diagnostics: `E4002` (name not in the stub), `E4003` (positional arity), `E4001` (argument type or not convertible). Modules without stubs are called dynamically.
- **Values:** arguments convert from their static Avocet types: numbers, `bool`, `str`, lists of those (copied into Python lists), and `py.Object`. `py.Object` methods: `attr(name)`, `to_f64()`, `to_f32()`, `to_i64()`, `to_bool()`, `to_str()`, `to_f64_list()`, `to_i64_list()`, `len()`, each returning `Result<_, PyError>`. `PyError` has `type_name()` and `message()`. Built-ins: `py.as_buffer(xs)`, `py.eval(src)`, `py.available()`, `py.free_threaded()`, `py.version()`.
- **Runtime.** CPython is loaded when the program runs through `AVOCET_PYTHON_LIB` or an interpreter found through `AVOCET_PYTHON` / `python3` / `python`. Calls and native object destruction attach to CPython and acquire the GIL on builds that enable it. A `memoryview` keeps its backing list pinned while views are open. The ownership path inserts Perceus drops for `py.Object` and `PyError` when the body supports native CFG lowering. Not yet supported: keyword arguments and calling methods on a `py.Object`.
- **MCP:** `avocet_query_symbol("py:numpy:mean")` returns the stub overloads and the projected Avocet call signature.

```avocet
use py "numpy" as np
use py "torch" as torch

pub fn z_score(data: [f32]) -> Result<[f32], PyError>
    requires data.len > 0
{
    let arr = py.as_buffer(data)?
    let mean: f32 = np.mean(arr)?
    let sd: f32 = np.std(arr)?
    if sd == 0.0 { return Ok(data) }
    return Ok(std.par.map(data, |x| (x - mean) / sd))
}

pub fn torch_gelu(data: [f32]) -> Result<py.Object, PyError> {
    let input = py.to_dlpack(data)?
    let tensor: py.Object = torch.from_dlpack(input)?
    let output: py.Object = torch.nn.functional.gelu(tensor)?
    return py.from_dlpack(output)
}
```

---

## 8. Forbidden Patterns (Anti-Hallucination Checklist)

| Forbidden (Other Languages) | Correct Avocet | Error / Reason |
| :--- | :--- | :--- |
| `fn f<'a>(x: &'a str)` | `fn f(x: str)` | No lifetimes or `&` syntax |
| `std::fs::read` / `Unit::Kelvin` | `std.fs.read` / `Unit.Kelvin` | Never use `::` |
| `if a && !b \|\| c` | `if a and not b or c` | Word operators only |
| `null` / `nil` / `None` | `none` (with type `T?`) | Lowercase `none` only |
| `try { ... } catch (e) { ... }` | `match res { Ok(v) => ... Err(e) => ... }` | No exceptions |
| `let x = 10;` | `let x = 10` | No semicolons |
| `class Sub extends Base` | `struct` + `trait` + `impl` | Composition only |
| `let f: f64 = int_val` | `let f: f64 = f64(int_val)` | No implicit casts |
| Assigning to an immutable parameter | `let mut local = input`, then update `local` | `E2042`. A `mut` parameter writes into the caller's value |
| Using `value: T?` or `Result<T, E>` as `T` | Use `??` with the fallback required by the task, or `?` when propagation is required and the return type supports it | `E4001`. The suggested default is a placeholder |
| `return ffi.c_str_view(p)` | `return ffi.c_str_view(p).to_owned()` | `E6010` view escape |
| `let x = f()` for an `async fn f` | `let x = await f()` | `E4029`. The caller is `async`, including `main` |
| `let hs = [s.spawn(\|\| f()), s.spawn(\|\| g())]` / `h: TaskHandle<T>?` | One local per handle (`let a = s.spawn(\|\| f())`), then `await a` inside the scope | `E2044` (`E6010` for `ffi.View`/`ffi.PinGuard`): scope-bound values are never stored in other values |
| `std.par.map(xs, \|x\| "{x}")` | Keep `std.par` pure / scalar only | `E5010` dynamic RC in kernel |
| `", ".join(xs)` / `xs.sort()` / `s.length()` | `xs.join(", ")` / `xs.sorted()` / `s.len` | `E4008` (rename patch where safe) |
| `?` in a closure written inline in `map`/`filter` | Use `match` or a `for` loop | `E4015` closure control flow |
| Deleting `requires`/`invariant` to pass | Add caller guard or fix logic | `W9001` contract weakened |
| `#[inline]` / `#[cfg(...)]` / `@cfg(...)` | `@inline`; keep platform differences in `std`, HAL, or packages | `E1001` for `#`; `E4020` for unknown attributes. No conditional compilation |

---

## 9. AI Agent MCP Self-Healing Protocol

`avocet spec` prints the exact embedded `avocet://spec/compact` resource to stdout without a network connection or MCP session.

1. **Query before coding:** Call `avocet_query_symbol` for standard library, C headers (`"c:header.h:fn"`), or Python modules (`"py:mod:fn"`) before guessing signatures.
2. **Validate in memory first:** Before writing to disk, call `avocet_check(files, include_patches=true)` to receive AI-JSON diagnostics.
3. **Apply deterministic patches:** Consider the latest `safe_auto_apply: true` patches first. Pass `<diagnostic.id>:<patch.patch_id>` to `avocet_apply_patch` when the edit preserves the required behavior. A `review_unsupported_operation` patch contains guidance for manual review. Review edits that change a public signature, choose a fallback, or affect arithmetic semantics against the task.
4. **Escalation guardrail:** If the same `(file, code, line)` error repeats twice or `escalation_recommended: true` is returned, stop guessing and ask the user with a structured summary.
5. **Verify before saving:** Run `avocet_run_tests` to confirm inline `test` blocks and `ensures` postconditions pass before committing to disk.
