#![cfg(feature = "mlir")]
//! Updating a part of a map entry keeps what the right side or an argument changed in the same
//! entry, as it does for list elements, on every backend.
use std::{fs, path::PathBuf, process::Command};

const CASES: &str = r#"
struct R { n: i64, k: i64, tags: [str] }
struct Box { name: str, m: {str: R} }
struct Pos {
    v: i64
    w: i64
    invariant v > 0
}
impl R {
    fn add(mut self, v: i64) -> i64 {
        self.n += v
        return self.n
    }
}
impl Box {
    fn touch(mut self) -> i64 {
        self.m["a"].k = 70
        return 5
    }
    fn update(mut self) {
        self.m["a"].n = self.touch()
        self.m["a"].n += self.touch()
    }
}
fn fresh() -> {str: R} {
    return {"a": R { n: 1, k: 1, tags: ["t" + "0"] }}
}
fn record(m: mut {str: R}) -> i64 {
    m["a"] = R { n: 50, k: 7, tags: ["x" + "1", "y"] }
    return 1
}
fn rename(m: mut {str: R}) -> str {
    m["a"].k = 8
    m["a"].tags.push("r" + "2")
    return "new" + "!"
}
fn items(m: mut {str: [i64]}) -> i64 {
    m["a"] = [50, 60, 70]
    return 1
}
fn inner(m: mut {str: {i64: [i64]}}) -> i64 {
    m["a"][1] = [5, 6, 7]
    m["a"][2] = [8]
    return 1
}
fn deep(m: mut {str: {i64: i64}}) -> i64 {
    m["a"][1] = 40
    m["a"][2] = 41
    return 1
}
fn pos(m: mut {str: Pos}) -> i64 {
    m["a"].w = 9
    return 3
}
fn key(m: mut {str: R}) -> str {
    m["a"].k = 11
    return "a"
}
fn show(t: str, r: R) {
    println("{t} {r.n} {r.k} {r.tags.join(",")}")
}
fn drop_count(m: mut {str: i64}) -> i64 {
    let gone = m.remove("a")
    assert not m.contains("a")
    return 10
}
fn drop_name(m: mut {str: str}) -> str {
    let gone = m.remove("a")
    assert not m.contains("a")
    return "!"
}
// An entry that is itself the target is inserted again, as a plain assignment does.
fn removed_entries() {
    let mut m = {"a": 1, "b": 2}
    let shared = m
    m["a"] += drop_count(m)
    println("reinsert {m["a"]} {m["b"]} {m.len} {shared["a"]} {shared.len}")
    m["a"] = drop_count(m)
    println("reinsert {m["a"]} {m["b"]} {m.len}")
    let mut names = {"a": "n{m.len}", "b": "k"}
    let kept = names
    names["a"] += drop_name(names)
    println("reinsert {names["a"]} {names["b"]} {names.len} {kept["a"]} {kept.len}")
}
fn cases() -> i64 {
    let mut m = fresh()
    let shared = m
    m["a"].n = record(m)
    show("field", m["a"])
    show("shared", shared["a"])
    m = fresh()
    m["a"].n += record(m)
    show("compound", m["a"])
    m = fresh()
    m["a"].tags[0] = rename(m)
    show("element", m["a"])
    m = fresh()
    m["a"].tags.push(rename(m))
    show("push", m["a"])
    m = fresh()
    println("add {m["a"].add(record(m))}")
    show("method", m["a"])
    m = fresh()
    m[key(m)].n = 3
    show("key", m["a"])
    let mut l = {"a": [1, 2]}
    l["a"][0] = items(l)
    println("list {l["a"][0]} {l["a"][1]} {l["a"].len}")
    l = {"a": [1, 2]}
    l["a"][1] += items(l)
    println("list {l["a"][0]} {l["a"][1]} {l["a"].len}")
    let mut d = {"a": {1: [1, 2]}}
    d["a"][1][0] = inner(d)
    println("nested {d["a"][1][0]} {d["a"][1].len} {d["a"].len}")
    let mut e = {"a": {1: 1}}
    e["a"][1] += deep(e)
    println("leaf {e["a"][1]} {e["a"][2]}")
    e = {"a": {1: 1}}
    e["a"][3] = deep(e)
    println("leaf {e["a"][1]} {e["a"][2]} {e["a"][3]}")
    let mut p = {"a": Pos { v: 1, w: 1 }}
    p["a"].v = pos(p)
    println("invariant {p["a"].v} {p["a"].w}")
    let mut b = Box { name: "b", m: fresh() }
    b.update()
    println("self {b.m["a"].n} {b.m["a"].k}")
    removed_entries()
    return 1
}
"#;

const EXPECTED: &[&str] = &[
    "field 1 7 x1,y",
    "shared 1 1 t0",
    "compound 2 7 x1,y",
    "element 1 8 new!,r2",
    "push 1 8 t0,r2,new!",
    "add 51",
    "method 51 7 x1,y",
    "key 3 11 t0",
    "list 1 60 3",
    "list 50 3 3",
    "nested 1 3 2",
    "leaf 2 41",
    "leaf 40 41 1",
    "invariant 3 9",
    "self 10 70",
    "reinsert 11 2 2 1 2",
    "reinsert 10 2 2",
    "reinsert n2! k 2 n2 2",
    "1",
];

const TRAPS: &str = r#"
struct R { n: i64, xs: [i64] }
impl R {
    fn add(mut self, v: i64) {
        self.n += v
    }
}
fn loud() -> i64 {
    println("ran")
    return 1
}
fn clear(m: mut {str: R}) -> i64 {
    m = {"b": R { n: 1, xs: [1] }}
    return loud()
}
pub fn main() {
    let mut m = {"a": R { n: 1, xs: [1] }}
    STATEMENT
    println("stored")
}
"#;

fn run(command: &mut Command) -> (bool, String, String) {
    let output = command.output().unwrap();
    (
        output.status.success(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

fn avocet() -> Command {
    Command::new(env!("CARGO_BIN_EXE_avocet"))
}

/// Runs `source` on the JIT, Debug, LLVM Release and WASM: `(backend, success, stdout, stderr)`.
fn on_every_backend(name: &str, source: &str) -> Vec<(&'static str, bool, String, String)> {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("avocet_map_entry_{name}_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join("case.avo");
    fs::write(&file, source).unwrap();
    let mut results = Vec::new();
    let (ok, out, err) = run(avocet().arg("run").arg(&file));
    results.push(("jit", ok, out, err));
    for (backend, arg) in [("debug", None), ("release", Some("--release"))] {
        let exe = dir.join(format!("{backend}{}", std::env::consts::EXE_SUFFIX));
        let (ok, _, err) = run(avocet()
            .arg("build")
            .args(arg)
            .arg("-o")
            .arg(&exe)
            .arg(&file));
        assert!(ok, "{backend}: {err}");
        let (ok, out, err) = run(&mut Command::new(&exe));
        results.push((backend, ok, out, err));
    }
    let wasm = dir.join("case.wasm");
    let (ok, _, err) = run(avocet()
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(&file));
    assert!(ok, "wasm: {err}");
    let (ok, out, err) = run(Command::new("wasmtime")
        .args(["run", "-C", "cache=n"])
        .arg(&wasm));
    results.push(("wasm", ok, out, err));
    fs::remove_dir_all(dir).unwrap();
    results
}

#[test]
fn a_partial_update_keeps_the_other_changes_of_the_entry() {
    let source = format!("{CASES}\npub fn main() {{\n    println(\"{{cases()}}\")\n}}\n");
    for (backend, ok, out, err) in on_every_backend("values", &source) {
        assert!(ok, "{backend}: {err}");
        assert_eq!(out.lines().collect::<Vec<_>>(), EXPECTED, "{backend}");
    }
}

#[test]
fn entry_values_are_released_once() {
    let file = std::env::temp_dir().join(format!("avocet_map_entry_{}.avo", std::process::id()));
    let test = "\ntest \"cases\" {\n    assert cases() == 1\n}\n";
    fs::write(&file, format!("{CASES}{test}")).unwrap();
    let (ok, out, err) = run(avocet()
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .arg("test")
        .arg(&file));
    fs::remove_file(&file).unwrap();
    assert!(ok && out.contains("1 passed"), "{out}{err}");
}

/// The key is checked where a list checks its bound: after the right side or the arguments of a
/// plain update, and before the right side of a compound assignment, which reads the target.
fn assert_missing_key_traps(name: &str, statement: &str, printed: &str) {
    for (backend, ok, out, err) in on_every_backend(name, &TRAPS.replace("STATEMENT", statement)) {
        assert!(!ok, "{name} {backend}");
        assert_eq!(out, printed, "{name} {backend}");
        assert!(err.contains("E3099"), "{name} {backend}: {err}");
    }
}

#[test]
fn missing_key_traps_on_plain_field_store() {
    assert_missing_key_traps("plain", "m[\"z\"].n = loud()", "ran\n");
}

#[test]
fn missing_key_traps_on_push() {
    assert_missing_key_traps("push", "m[\"z\"].xs.push(loud())", "ran\n");
}

#[test]
fn missing_key_traps_on_mut_method() {
    assert_missing_key_traps("method", "m[\"z\"].add(loud())", "ran\n");
}

#[test]
fn missing_key_traps_before_rhs_on_compound_assign() {
    assert_missing_key_traps("compound", "m[\"z\"].n += loud()", "");
}

#[test]
fn removed_key_traps_on_plain_field_store() {
    assert_missing_key_traps("removed", "m[\"a\"].n = clear(m)", "ran\n");
}

#[test]
fn removed_key_traps_on_compound_assign_store() {
    assert_missing_key_traps("removed_compound", "m[\"a\"].n += clear(m)", "ran\n");
}

#[test]
fn removed_key_traps_on_mut_method() {
    assert_missing_key_traps("removed_method", "m[\"a\"].add(clear(m))", "ran\n");
}
