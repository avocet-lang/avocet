//! A constant of another module has the same value on every backend, wherever it is written:
//! bodies, constants made from it, contracts, declared defaults and struct invariants.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const LIB: &str = r#"pub const N: i64 = 41
pub const S: str = "héllo"
pub const F: f64 = 1.5
pub const G: f32 = 0.25
pub const B: bool = true
pub const U: u64 = 18446744073709551615
pub const W: u8 = 200
pub const MIN: i64 = -9223372036854775808
pub const INF: f64 = 1e300 * 1e300
const BASE: i64 = 20
pub const D: i64 = BASE * 2 + 2

pub struct Acc {
    pub v: i64
    invariant v < D
}
"#;

/// Reaches `lib` through an alias and re-exports values made from its constants.
const MID: &str = "use lib as l\n\npub const Y: i64 = l.D - l.N\npub const S: str = l.S\n";

const MAIN: &str = r#"use lib
use mid

const M: i64 = lib.N * 2 + mid.Y
const D: i64 = 1000

struct P {
    x: i64 = lib.D
    invariant x <= lib.D
}

fn add(a: i64, b: i64 = lib.N) -> i64 { return a + b }

fn below(x: u64) -> bool
    requires x <= lib.U
    ensures result == (x < lib.U)
{
    return x < lib.U
}

async fn later() -> i64 {
    const Q: i64 = lib.N + M
    return Q
}

pub async fn main() {
    println("{lib.N} {lib.S} {lib.B} {lib.D} {D} {lib.MIN}")
    println("{lib.F > 1.0} {lib.G < 1.0} {lib.INF > 1.0} {i64(lib.W)}")
    println("{lib.U > u64(5)} {below(u64(3))} {below(lib.U)}")
    println("{M} {mid.S} {mid.Y}")
    let xs = [1, 2, 3]
    println("{xs[lib.N - 40]} {add(1)} {await later()}")
    let p = P {}
    let mut a = lib.Acc { v: 3 }
    a.v = lib.N
    println("{p.x} {a.v}")
}

test "constants" {
    assert M == 83
    assert lib.U > u64(5)
    assert add(1) == 42
}
"#;

const EXPECTED: &str = "41 héllo true 42 1000 -9223372036854775808
true true true 200
true true false
83 héllo 1
2 42 124
42 41
";

fn avocet(args: &[&str], file: &Path) -> (bool, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_avocet"))
        .args(args)
        .arg(file)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    let text = [output.stdout, output.stderr].concat();
    (
        output.status.success(),
        String::from_utf8_lossy(&text).replace("\r\n", "\n"),
    )
}

/// A directory with `files`, whose `main.avo` is the program.
fn case(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!(
        "avocet_imported_const_{name}_{}",
        std::process::id()
    ));
    for (path, text) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    let main = dir.join("main.avo");
    (dir, main)
}

fn llvm_missing(text: &str) -> bool {
    text.contains("LLVM compiler unavailable")
        && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
}

/// Runs a component under the Wasmtime CLI; `None` when it is not installed.
fn wasmtime(wasm: &Path) -> Option<(bool, String)> {
    let output = match Command::new("wasmtime").arg("run").arg(wasm).output() {
        Ok(output) => output,
        Err(_) => {
            assert!(
                std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
                "wasmtime is required"
            );
            eprintln!("skipping: wasmtime is not installed");
            return None;
        }
    };
    let text = [output.stdout, output.stderr].concat();
    Some((
        output.status.success(),
        String::from_utf8_lossy(&text).replace("\r\n", "\n"),
    ))
}

#[test]
fn native_targets_agree() {
    let (dir, main) = case(
        "native",
        &[("lib.avo", LIB), ("mid.avo", MID), ("main.avo", MAIN)],
    );
    let (ok, text) = avocet(&["run"], &main);
    assert!(ok && text == EXPECTED, "{text}");
    let (ok, text) = avocet(&["run", "--release"], &main);
    assert!(llvm_missing(&text) || ok && text == EXPECTED, "{text}");
    let (ok, text) = avocet(&["test"], &main);
    assert!(ok, "{text}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn wasm_agrees_with_native() {
    let (dir, main) = case(
        "wasm",
        &[("lib.avo", LIB), ("mid.avo", MID), ("main.avo", MAIN)],
    );
    let (ok, text) = avocet(&["check", "--target", "wasm32-wasip2"], &main);
    assert!(ok, "{text}");
    let wasm = dir.join("main.wasm");
    let out = wasm.to_str().unwrap();
    let (ok, text) = avocet(&["build", "--target", "wasm32-wasip2", "-o", out], &main);
    assert!(ok, "{text}");
    if let Some((ok, text)) = wasmtime(&wasm) {
        assert!(ok && text == EXPECTED, "{text}");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// The package's module name qualifies its constants, as a file's does.
#[test]
fn a_workspace_package_exports_constants_to_wasm() {
    let (dir, _) = case(
        "package",
        &[
            (
                "avocet.toml",
                "[workspace]\nmembers = [\"app\", \"limits\"]\ndefault-member = \"app\"\n",
            ),
            (
                "limits/avocet.toml",
                "[package]\nname = \"limits\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
            ),
            (
                "limits/src/lib.avo",
                "const K: i64 = 6\npub const MAX: i64 = K * 7\n",
            ),
            (
                "app/avocet.toml",
                "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\nlimits = { path = \"../limits\" }\n",
            ),
            (
                "app/src/main.avo",
                "use limits\n\nconst NEXT: i64 = limits.MAX + 1\n\npub fn main() { println(\"{limits.MAX} {NEXT}\") }\n",
            ),
        ],
    );
    let wasm = dir.join("app.wasm");
    let out = wasm.to_str().unwrap();
    let (ok, text) = avocet(&["build", "--target", "wasm32-wasip2", "-o", out], &dir);
    assert!(ok, "{text}");
    if let Some((ok, text)) = wasmtime(&wasm) {
        assert!(ok && text == "42 43\n", "{text}");
    }
    let (ok, text) = avocet(&["run"], &dir);
    assert!(ok && text == "42 43\n", "{text}");
    fs::remove_dir_all(dir).unwrap();
}

/// Only `lib.avo` changes, so the caches must see its constant in the importer's code.
#[test]
fn a_changed_constant_reaches_a_cached_importer() {
    let main =
        "use lib\n\nconst M: i64 = lib.N * 2\n\npub fn main() { println(\"{lib.N} {M}\") }\n";
    let (dir, main) = case(
        "cache",
        &[
            ("lib.avo", "const K: i64 = 1\npub const N: i64 = K + 1\n"),
            ("main.avo", main),
        ],
    );
    for (k, expected) in [(1, "2 4\n"), (5, "6 12\n")] {
        let lib = format!("const K: i64 = {k}\npub const N: i64 = K + 1\n");
        fs::write(dir.join("lib.avo"), lib).unwrap();
        for args in [&["run"][..], &["run", "--release"]] {
            let (ok, text) = avocet(args, &main);
            assert!(
                llvm_missing(&text) || ok && text == expected,
                "{args:?}: {text}"
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn arithmetic_on_an_imported_constant_is_checked_at_compile_time() {
    let main = "use lib\n\nconst A: u64 = lib.U + 1\nconst B: i64 = lib.N / (lib.D - 42)\n\npub fn main() {}\n";
    let (dir, main) = case("errors", &[("lib.avo", LIB), ("main.avo", main)]);
    for args in [
        &["check"][..],
        &["check", "--target", "wasm32-wasip2"],
        &["run"],
    ] {
        let (ok, text) = avocet(args, &main);
        assert!(!ok, "{args:?}: {text}");
        assert_eq!(text.matches("error[").count(), 2, "{args:?}: {text}");
        assert!(text.contains("error[E3021]"), "{args:?}: {text}");
        assert!(text.contains("main.avo:3:16"), "{args:?}: {text}");
        assert!(text.contains("error[E3020]"), "{args:?}: {text}");
        assert!(text.contains("main.avo:4:16"), "{args:?}: {text}");
    }
    fs::remove_dir_all(dir).unwrap();
}

/// `lib.Acc` limits `v` by the `D` of `lib`, not by the importer's constant of that name.
#[test]
fn an_imported_invariant_uses_the_constants_of_its_own_module() {
    let main = "use lib\n\nconst D: i64 = 1000\n\npub fn main() {\n    let mut a = lib.Acc { v: 3 }\n    a.v = 500\n    println(\"{a.v} {D}\")\n}\n";
    let (dir, main) = case("invariant", &[("lib.avo", LIB), ("main.avo", main)]);
    for args in [&["run"][..], &["run", "--release"]] {
        let (ok, text) = avocet(args, &main);
        assert!(
            llvm_missing(&text) || !ok && text.contains("E3014"),
            "{args:?}: {text}"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

/// Constants of the module, of another module and of a block, as a list index.
#[test]
fn a_constant_indexes_a_list_on_every_backend() {
    let main = r#"use lib
const IDX: i64 = 1
struct R { xs: [i64] }
fn set(xs: mut [i64]) { xs[IDX] = 7
    xs[lib.J] += IDX }
pub fn main() {
    const L: i64 = 0
    let mut xs = [1, 2, 3]
    let mut r = R { xs: [4, 5, 6] }
    let g = [[1, 2], [3, 4]]
    set(xs)
    r.xs[IDX] = xs[IDX] + 1
    r.xs[lib.J] -= 1
    let s = ["a", "b"]
    println("{xs[L]} {xs[IDX]} {xs[lib.J]} {r.xs[IDX]} {r.xs[lib.J]} {g[IDX][L]} {s[IDX]}")
}
test "t" { let xs = [1, 2]
    assert xs[IDX] == 2 }
"#;
    let expected = "1 7 4 8 5 3 b\n";
    let (dir, main) = case(
        "index",
        &[("lib.avo", "pub const J: i64 = 2\n"), ("main.avo", main)],
    );
    for args in [&["run"][..], &["run", "--release"]] {
        let (ok, text) = avocet(args, &main);
        assert!(
            llvm_missing(&text) || ok && text == expected,
            "{args:?}: {text}"
        );
    }
    let (ok, text) = avocet(&["test"], &main);
    assert!(ok, "{text}");
    let wasm = dir.join("main.wasm");
    let out = wasm.to_str().unwrap();
    let (ok, text) = avocet(&["build", "--target", "wasm32-wasip2", "-o", out], &main);
    assert!(ok, "{text}");
    if let Some((ok, text)) = wasmtime(&wasm) {
        assert!(ok && text == expected, "{text}");
    }
    fs::remove_dir_all(dir).unwrap();
}
