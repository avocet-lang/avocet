//! End-to-end verification for foreign-module records and enums in WASM WIT exports
//! (`docs/hotfix/completed/2026-12-26-wit-foreign-types.md`, DESIGN-CG-005).
//!
//! Verifies:
//! 1. Cross-backend parity (JIT, Debug, strict LLVM Release without Cranelift fallback, WASM)
//!    and ownership (allocation audit + WASM heap stats + 8 MiB component memory stress loop).
//! 2. Actual Wasmtime Component Model calls across canonical ABI for params, returns, `mut`
//!    params, nested & transitive records, lists, `Option`, `Result`, tuples, payload enums
//!    (unit, single-record tuple variant, multi-element tuple variant, struct variant),
//!    same-named types across modules, import aliases, and workspace exported submodules.
//! 3. Unused foreign types stay out of WIT and do not cause collisions or unsupported errors.
//! 4. Unsupported shapes report a single `E4017` at the offending entry declaration in both
//!    `check` and `build`, and foreign WIT name collisions report `E4027` with both files.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "avocet_wit_foreign_{name}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let full = self.path.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&full, content).unwrap();
        full
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn avocet_bin() -> &'static str {
    env!("CARGO_BIN_EXE_avocet")
}

fn run_avocet(args: &[&str]) -> Output {
    Command::new(avocet_bin())
        .args(args)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n")
}

fn combined(output: &Output) -> String {
    format!(
        "{}{}",
        stdout(output),
        String::from_utf8_lossy(&output.stderr).replace("\r\n", "\n")
    )
}

fn parse_json(output: &Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "invalid AI-JSON ({e}):\nstdout:\n{}\nstderr:\n{}",
            stdout(output),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn python_with_wasmtime() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from("python"),
        PathBuf::from("python3"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.venv/Scripts/python.exe"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.venv/bin/python3"),
    ];
    let found = candidates.into_iter().find(|python| {
        Command::new(python)
            .args(["-c", "import wasmtime"])
            .output()
            .is_ok_and(|o| o.status.success())
    });
    assert!(
        found.is_some() || std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
        "Python wasmtime is required when AVOCET_REQUIRE_WASMTIME is set"
    );
    found
}

fn wasmtime_run(wasm: &Path) -> Option<Output> {
    match Command::new("wasmtime").arg("run").arg(wasm).output() {
        Ok(output) => Some(output),
        Err(_) => {
            assert!(
                std::env::var_os("AVOCET_REQUIRE_WASMTIME").is_none(),
                "wasmtime CLI is required when AVOCET_REQUIRE_WASMTIME is set"
            );
            None
        }
    }
}

fn run_strict_release_build(args: &[&str]) -> bool {
    let out = run_avocet(args);
    let text = combined(&out);
    if !out.status.success()
        && text.contains("LLVM compiler unavailable")
        && std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none()
    {
        return false;
    }
    assert!(out.status.success(), "strict release build failed:\n{text}");
    assert!(
        !text.contains("Cranelift fallback") && !text.contains("left to Cranelift"),
        "strict release fell back to Cranelift:\n{text}"
    );
    true
}

const LEAF_AVO: &str = r#"pub struct Item {
    pub id: i64
    pub label: str
    pub small: u8
}

pub struct Hidden {
    pub secret: {str: i64}
}

pub enum Color {
    Red
    Green
    Blue
}
"#;

const OTHER_AVO: &str = r#"pub struct Item {
    pub code: i32
    pub tag: str
}

pub enum Event {
    Empty
    Wrapped(Item)
    Pair(i64, Item)
    Named { item: Item, note: str }
}
"#;

const MID_AVO: &str = r#"use leaf

pub struct Envelope {
    pub leaf: leaf.Item
    pub color: leaf.Color
    pub tags: [str]
}

pub fn make_hidden() -> leaf.Hidden {
    return leaf.Hidden { secret: { "k": 42 } }
}
"#;

const MAIN_AVO: &str = r#"use leaf as lf
use other
use mid

pub struct Item {
    pub local_id: i64
}

impl Item {
    pub fn pair_foreign(self, x: lf.Item) -> lf.Item {
        return lf.Item { id: self.local_id + x.id, label: x.label, small: x.small }
    }
}

pub struct LocalWrap {
    pub a: lf.Item
    pub b: other.Item
    pub own: Item
}

pub enum LocalChoice {
    Mine(Item)
    Foreign(lf.Item)
    Both { e: other.Event, c: lf.Color }
}

pub fn take_and_return(x: lf.Item) -> lf.Item {
    return lf.Item { id: x.id + 1, label: "{x.label}!", small: x.small }
}

pub fn mut_item(x: mut lf.Item, suffix: str) -> i64 {
    x.id += 10
    x.label = "{x.label}-{suffix}"
    return x.id
}

pub fn combine_same_names(a: lf.Item, b: other.Item, c: Item) -> LocalWrap {
    return LocalWrap { a: a, b: b, own: c }
}

pub fn nested_envelope(env: mid.Envelope) -> mid.Envelope {
    let mut tags = env.tags
    tags.push("done")
    return mid.Envelope { leaf: env.leaf, color: env.color, tags: tags }
}

pub fn container_roundtrip(
    xs: [lf.Item],
    opt: other.Item?,
    res: Result<mid.Envelope, other.Event>,
    pair: (lf.Color, other.Item),
) -> Result<([lf.Item], other.Item?, mid.Envelope), other.Event> {
    let (_, extra) = pair
    match res {
        Ok(env) => {
            let mut out = xs
            out.push(env.leaf)
            let chosen = match opt {
                Some(v) => Some(v)
                none => Some(extra)
            }
            return Ok((out, chosen, env))
        }
        Err(ev) => {
            return Err(ev)
        }
    }
}

pub fn event_score(e: other.Event) -> i64 {
    match e {
        other.Event.Empty => { return 0 }
        other.Event.Wrapped(it) => { return i64(it.code) }
        other.Event.Pair(k, it) => { return k + i64(it.code) }
        other.Event.Named { item, note } => { return i64(item.code) + note.len }
    }
}

pub fn mirror_event(e: other.Event) -> other.Event {
    return e
}

pub fn mirror_choice(c: LocalChoice) -> LocalChoice {
    return c
}

fn private_uses_hidden() -> i64 {
    let h = mid.make_hidden()
    return h.secret["k"]
}

pub fn main() {
    let mut a = lf.Item { id: 5, label: "a", small: 7 }
    let a2 = take_and_return(a)
    let updated = mut_item(a, "end")
    let b = other.Item { code: 12, tag: "b" }
    let c = Item { local_id: 99 }
    let w = combine_same_names(a2, b, c)
    let env = nested_envelope(mid.Envelope { leaf: w.a, color: lf.Color.Green, tags: ["t1"] })
    let ev1 = other.Event.Wrapped(other.Item { code: 11, tag: "w" })
    let ev2 = other.Event.Pair(20, other.Item { code: 3, tag: "p" })
    let ev3 = other.Event.Named { item: other.Item { code: 4, tag: "n" }, note: "hello" }
    let ok_res = container_roundtrip(
        [a],
        none,
        Ok(env),
        (lf.Color.Blue, other.Item { code: 8, tag: "ex" }),
    )
    let ok_count = match ok_res {
        Ok(tup) => {
            let (xs, opt_it, e_out) = tup
            let opt_code = match opt_it {
                Some(it) => i64(it.code)
                none => -1
            }
            xs.len + opt_code + e_out.tags.len
        }
        Err(_) => -99
    }
    let err_res = container_roundtrip([], Some(b), Err(ev1), (lf.Color.Red, b))
    let err_score = match err_res {
        Ok(_) => -1
        Err(ev) => event_score(mirror_event(ev))
    }
    let ch = mirror_choice(LocalChoice.Both { e: ev3, c: lf.Color.Red })
    let ch_score = match ch {
        LocalChoice.Mine(m) => m.local_id
        LocalChoice.Foreign(f) => f.id
        LocalChoice.Both { e, c: _ } => event_score(e)
    }
    println("{updated} {a.label} {w.own.local_id} {ok_count} {err_score} {event_score(ev2)} {ch_score} {private_uses_hidden()}")
}
"#;

const EXPECTED_MAIN_OUT: &str = "15 a-end 99 12 11 23 9 42\n";

#[test]
fn foreign_types_parity_and_component_canonical_abi() {
    let dir = TempDir::new("parity_abi");
    dir.write("leaf.avo", LEAF_AVO);
    dir.write("other.avo", OTHER_AVO);
    dir.write("mid.avo", MID_AVO);
    let main = dir.write("main.avo", MAIN_AVO);
    let main_s = main.to_str().unwrap();

    // 1. JIT (`avocet run` with strict allocation audit)
    let jit = run_avocet(&["run", main_s]);
    assert!(jit.status.success(), "JIT failed:\n{}", combined(&jit));
    assert_eq!(stdout(&jit), EXPECTED_MAIN_OUT);

    // 2. Debug AOT
    let debug_bin = dir
        .path()
        .join(format!("app_debug{}", std::env::consts::EXE_SUFFIX));
    let debug_build = run_avocet(&["build", "-o", debug_bin.to_str().unwrap(), main_s]);
    assert!(
        debug_build.status.success(),
        "Debug build failed:\n{}",
        combined(&debug_build)
    );
    let debug_run = Command::new(&debug_bin)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    assert!(
        debug_run.status.success(),
        "Debug run failed:\n{}",
        combined(&debug_run)
    );
    assert_eq!(stdout(&debug_run), EXPECTED_MAIN_OUT);

    // 3. Strict LLVM Release (no `--allow-cranelift-fallback`)
    let release_bin = dir
        .path()
        .join(format!("app_release{}", std::env::consts::EXE_SUFFIX));
    if run_strict_release_build(&[
        "build",
        "--release",
        "-o",
        release_bin.to_str().unwrap(),
        main_s,
    ]) {
        let rel_run = Command::new(&release_bin)
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .output()
            .unwrap();
        assert!(
            rel_run.status.success(),
            "Release run failed:\n{}",
            combined(&rel_run)
        );
        assert_eq!(stdout(&rel_run), EXPECTED_MAIN_OUT);
    }

    // 4. WASM check and build
    let wasm_check = run_avocet(&["check", "--target", "wasm32-wasip2", main_s]);
    assert!(
        wasm_check.status.success(),
        "WASM check failed:\n{}",
        combined(&wasm_check)
    );
    let wasm_out = dir.path().join("app.wasm");
    let wasm_build = run_avocet(&[
        "build",
        "--target",
        "wasm32-wasip2",
        "-o",
        wasm_out.to_str().unwrap(),
        main_s,
    ]);
    assert!(
        wasm_build.status.success(),
        "WASM build failed:\n{}",
        combined(&wasm_build)
    );
    let wit = fs::read_to_string(dir.path().join("app.wit")).unwrap();
    for expected in [
        "record item {",
        "record leaf-item {",
        "record other-item {",
        "record mid-envelope {",
        "record local-wrap {",
        "enum leaf-color {",
        "variant other-event {",
        "record other-event-named-payload {",
        "variant local-choice {",
        "record local-choice-both-payload {",
        "take-and-return: func(x: leaf-item) -> leaf-item;",
        "mut-item: func(x: leaf-item, suffix: string) -> tuple<s64, leaf-item>;",
        "combine-same-names: func(a: leaf-item, b: other-item, c: item) -> local-wrap;",
        "nested-envelope: func(env: mid-envelope) -> mid-envelope;",
        "item-pair-foreign: func(self-val: item, x: leaf-item) -> leaf-item;",
    ] {
        assert!(
            wit.contains(expected),
            "missing '{expected}' in WIT:\n{wit}"
        );
    }
    for forbidden in ["hidden", "lf-item", "make-hidden", "private-uses-hidden"] {
        assert!(
            !wit.contains(forbidden),
            "unexpected '{forbidden}' in WIT:\n{wit}"
        );
    }

    // 5. WASM CLI execution + heap stats (zero leaks, allocs == frees)
    let stats_wasm = dir.path().join("app_stats.wasm");
    let stats_build = Command::new(avocet_bin())
        .env("AVOCET_WASM_HEAP_STATS", "1")
        .args([
            "build",
            "--target",
            "wasm32-wasip2",
            "-o",
            stats_wasm.to_str().unwrap(),
            main_s,
        ])
        .output()
        .unwrap();
    assert!(
        stats_build.status.success(),
        "heap stats build failed:\n{}",
        combined(&stats_build)
    );
    if let Some(run) = wasmtime_run(&stats_wasm) {
        assert!(
            run.status.success(),
            "wasmtime run failed:\n{}",
            combined(&run)
        );
        assert_eq!(stdout(&run), EXPECTED_MAIN_OUT);
        let stderr = String::from_utf8(run.stderr).unwrap();
        let vals: Vec<i64> = stderr.lines().map(|l| l.parse().unwrap()).collect();
        let [allocs, frees, _reused, live_bytes, _peak, _pages] = vals[..] else {
            panic!("unexpected heap stats output: {stderr}");
        };
        assert_eq!(live_bytes, 0, "WASM heap leaked {live_bytes} bytes");
        assert_eq!(allocs, frees, "WASM allocs ({allocs}) != frees ({frees})");
    }

    // 6. Wasmtime Component Model invocation + 8 MiB memory-bounded ownership stress test
    if let Some(python) = python_with_wasmtime() {
        let component = dir.path().join("app.component.wasm");
        let py_script = r#"
import sys
from wasmtime import Store, WasiConfig
from wasmtime.component import Component, Linker, Record, Variant

path = sys.argv[1]
store = Store()
store.set_limits(memory_size=8 << 20)
cfg = WasiConfig()
cfg.inherit_stdout()
store.set_wasi(cfg)
linker = Linker(store.engine)
linker.add_wasip2()
app = linker.instantiate(store, Component.from_file(store.engine, path))
iface = app.get_export_index(store, "avocet:main/exports@0.1.0")
assert iface is not None

def call(name, *args):
    idx = app.get_export_index(store, name, iface)
    assert idx is not None, name
    fn = app.get_func(store, idx)
    res = fn(store, *args)
    fn.post_return(store)
    return res

def mk_leaf(i, label, small):
    r = Record(); r.id = i; r.label = label; r.small = small
    return r

def mk_other(code, tag):
    r = Record(); r.code = code; r.tag = tag
    return r

def mk_local(local_id):
    r = Record(); setattr(r, "local-id", local_id)
    return r

def mk_env(leaf, color, tags):
    r = Record(); r.leaf = leaf; r.color = color; r.tags = tags
    return r

def mk_named(item, note):
    r = Record(); r.item = item; r.note = note
    return r

# Direct param & return (alias lf -> leaf-item)
ret = call("take-and-return", mk_leaf(41, "한글", 250))
assert ret.id == 42 and ret.label == "한글!" and ret.small == 250, ret.__dict__

# mut foreign record param
new_id, updated = call("mut-item", mk_leaf(7, "base", 3), "tail")
assert new_id == 17 and updated.id == 17 and updated.label == "base-tail" and updated.small == 3

# Same-named types across leaf, other, and entry module
wrap = call("combine-same-names", mk_leaf(1, "l", 2), mk_other(-9, "o"), mk_local(33))
assert wrap.a.id == 1 and wrap.a.label == "l" and wrap.a.small == 2
assert wrap.b.code == -9 and wrap.b.tag == "o"
assert getattr(wrap.own, "local-id") == 33

# Entry public method taking and returning a foreign record
paired = call("item-pair-foreign", mk_local(100), mk_leaf(23, "m", 5))
assert paired.id == 123 and paired.label == "m" and paired.small == 5

# Nested & transitive record across 3 modules
env = call("nested-envelope", mk_env(mk_leaf(9, "n", 4), "green", ["a", "b"]))
assert env.leaf.id == 9 and env.color == "green" and env.tags == ["a", "b", "done"]

# Payload enum: unit, 1-arg record tuple variant, 2-arg tuple variant, struct variant
assert call("event-score", Variant("empty")) == 0
assert call("event-score", Variant("wrapped", mk_other(17, "w"))) == 17
assert call("event-score", Variant("pair", (100, mk_other(-5, "p")))) == 95
assert call("event-score", Variant("named", mk_named(mk_other(10, "n"), "abcd"))) == 14

m_wrap = call("mirror-event", Variant("wrapped", mk_other(77, "wrap")))
assert m_wrap.tag == "wrapped" and m_wrap.payload.code == 77 and m_wrap.payload.tag == "wrap"
m_pair = call("mirror-event", Variant("pair", (5, mk_other(6, "pr"))))
assert m_pair.tag == "pair" and m_pair.payload[0] == 5 and m_pair.payload[1].code == 6
m_named = call("mirror-event", Variant("named", mk_named(mk_other(8, "nm"), "ok")))
assert m_named.tag == "named" and m_named.payload.item.code == 8 and m_named.payload.note == "ok"

# Containers: List, Option, Result (Ok & Err), Tuple
# (wasmtime-py untags `result<record/tuple, variant>` because their Python classes are disjoint)
xs_out, opt_out, env_out = call(
    "container-roundtrip",
    [mk_leaf(1, "x", 1)],
    None,
    mk_env(mk_leaf(2, "y", 2), "blue", ["t"]),
    ("red", mk_other(55, "fallback")),
)
assert len(xs_out) == 2 and xs_out[1].label == "y"
assert opt_out.code == 55 and opt_out.tag == "fallback"
assert env_out.color == "blue"

err_val = call(
    "container-roundtrip",
    [],
    mk_other(3, "opt"),
    Variant("wrapped", mk_other(88, "boom")),
    ("green", mk_other(4, "ex")),
)
assert err_val.tag == "wrapped" and err_val.payload.code == 88 and err_val.payload.tag == "boom"

# Local enum wrapping foreign record & foreign enum
both_p = Record()
both_p.e = Variant("named", mk_named(mk_other(12, "b"), "hi"))
both_p.c = "blue"
c_out = call("mirror-choice", Variant("both", both_p))
assert c_out.tag == "both" and c_out.payload.c == "blue" and c_out.payload.e.payload.item.code == 12
c_for = call("mirror-choice", Variant("foreign", mk_leaf(5, "f", 9)))
assert c_for.tag == "foreign" and c_for.payload.id == 5 and c_for.payload.label == "f"

# Ownership stress loop: far more bytes cross the boundary than the 8 MiB limit allows if leaked.
big = "가" * 600
big_leaf = mk_leaf(1, big, 7)
big_other = mk_other(2, big)
big_env = mk_env(big_leaf, "red", [big, big])
big_named = Variant("named", mk_named(big_other, big))
big_wrapped = Variant("wrapped", big_other)
for _ in range(400):
    assert len(call("take-and-return", big_leaf).label) == 601
    assert call("mut-item", big_leaf, "z")[0] == 11
    assert call("mirror-event", big_wrapped).payload.code == 2
    assert call("mirror-event", big_named).payload.item.code == 2
    assert len(call("nested-envelope", big_env).tags) == 3
print("component-ok")
"#;
        let py_out = Command::new(python)
            .args(["-c", py_script])
            .arg(&component)
            .output()
            .unwrap();
        assert!(
            py_out.status.success(),
            "Python wasmtime component test failed:\n{}",
            combined(&py_out)
        );
        assert_eq!(stdout(&py_out).trim(), "component-ok");
    }
}

#[test]
fn workspace_package_and_exported_submodule_wit() {
    let dir = TempDir::new("workspace_pkg");
    let manifest = dir.write(
        "Avocet.toml",
        "[workspace]\nmembers = [\"app\", \"geo\", \"core-types\"]\ndefault-member = \"app\"\n",
    );
    dir.write(
        "core-types/Avocet.toml",
        "[package]\nname = \"core-types\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\n",
    );
    dir.write(
        "core-types/src/lib.avo",
        "pub struct Unit {\n    pub code: i64\n    pub label: str\n}\n",
    );
    dir.write(
        "geo/Avocet.toml",
        "[package]\nname = \"geo\"\nversion = \"0.1.0\"\nentry = \"src/lib.avo\"\nexports = [\"shapes\"]\n\n[dependencies]\ncore-types = { path = \"../core-types\" }\n",
    );
    dir.write(
        "geo/src/shapes.avo",
        r#"use core_types

pub struct Sq {
    pub w: i64
    pub unit: core_types.Unit
}

pub struct Unused {
    pub m: {str: i64}
}
"#,
    );
    dir.write(
        "geo/src/lib.avo",
        r#"use shapes
use core_types

pub struct Box {
    pub sq: shapes.Sq
}

pub fn sample(w: i64) -> Box {
    return Box { sq: shapes.Sq { w: w, unit: core_types.Unit { code: 10, label: "cm" } } }
}
"#,
    );
    dir.write(
        "app/Avocet.toml",
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"src/main.avo\"\n\n[dependencies]\ngeo = { path = \"../geo\" }\n",
    );
    dir.write(
        "app/src/main.avo",
        r#"use geo
use geo.shapes

pub fn area(b: geo.Box) -> i64 {
    return b.sq.w * b.sq.w + b.sq.unit.code
}

pub fn resize(b: geo.Box, w: i64) -> shapes.Sq {
    return shapes.Sq { w: w, unit: b.sq.unit }
}

pub fn main() {
    let b = geo.sample(6)
    let sq = resize(b, 4)
    println("{area(b)} {sq.w} {sq.unit.label}")
}
"#,
    );

    let manifest_s = manifest.to_str().unwrap();
    let expected = "46 4 cm\n";

    // JIT / workspace run (Debug)
    let run = run_avocet(&["run", "--manifest-path", manifest_s]);
    assert!(
        run.status.success(),
        "workspace run failed:\n{}",
        combined(&run)
    );
    assert_eq!(stdout(&run), expected);

    // Strict LLVM Release
    let rel_bin = dir
        .path()
        .join(format!("ws_rel{}", std::env::consts::EXE_SUFFIX));
    if run_strict_release_build(&[
        "build",
        "--release",
        "--manifest-path",
        manifest_s,
        "-o",
        rel_bin.to_str().unwrap(),
    ]) {
        let rel_run = Command::new(&rel_bin)
            .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
            .output()
            .unwrap();
        assert!(rel_run.status.success(), "workspace release run failed");
        assert_eq!(stdout(&rel_run), expected);
    }

    // WASM check & build
    let check = run_avocet(&[
        "check",
        "--manifest-path",
        manifest_s,
        "--target",
        "wasm32-wasip2",
    ]);
    assert!(
        check.status.success(),
        "workspace wasm check failed:\n{}",
        combined(&check)
    );

    let wasm_out = dir.path().join("ws.wasm");
    let build = run_avocet(&[
        "build",
        "--manifest-path",
        manifest_s,
        "--target",
        "wasm32-wasip2",
        "-o",
        wasm_out.to_str().unwrap(),
    ]);
    assert!(
        build.status.success(),
        "workspace wasm build failed:\n{}",
        combined(&build)
    );

    let wit = fs::read_to_string(dir.path().join("ws.wit")).unwrap();
    for expected_wit in [
        "record core-types-unit {",
        "record geo-box {",
        "record geo-shapes-sq {",
        "area: func(b: geo-box) -> s64;",
        "resize: func(b: geo-box, w: s64) -> geo-shapes-sq;",
    ] {
        assert!(
            wit.contains(expected_wit),
            "missing '{expected_wit}':\n{wit}"
        );
    }
    assert!(
        !wit.contains("unused"),
        "unused foreign struct leaked into WIT:\n{wit}"
    );

    if let Some(run) = wasmtime_run(&wasm_out) {
        assert!(
            run.status.success(),
            "wasmtime run failed:\n{}",
            combined(&run)
        );
        assert_eq!(stdout(&run), expected);
    }

    if let Some(python) = python_with_wasmtime() {
        let comp = dir.path().join("ws.component.wasm");
        let py_script = r#"
import sys
from wasmtime import Store, WasiConfig
from wasmtime.component import Component, Linker, Record

store = Store()
cfg = WasiConfig(); cfg.inherit_stdout(); store.set_wasi(cfg)
linker = Linker(store.engine); linker.add_wasip2()
app = linker.instantiate(store, Component.from_file(store.engine, sys.argv[1]))
iface = app.get_export_index(store, "avocet:main/exports@0.1.0")
area = app.get_func(store, app.get_export_index(store, "area", iface))
resize = app.get_func(store, app.get_export_index(store, "resize", iface))

u = Record(); u.code = 5; u.label = "mm"
sq = Record(); sq.w = 7; sq.unit = u
box = Record(); box.sq = sq

assert area(store, box) == 54
area.post_return(store)
out = resize(store, box, 9)
resize.post_return(store)
assert out.w == 9 and out.unit.code == 5 and out.unit.label == "mm"
print("ws-component-ok")
"#;
        let out = Command::new(python)
            .args(["-c", py_script])
            .arg(&comp)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "ws component call failed:\n{}",
            combined(&out)
        );
        assert_eq!(stdout(&out).trim(), "ws-component-ok");
    }
}

#[test]
fn unsupported_foreign_types_report_single_e4017_at_function_span_in_check_and_build() {
    let lib_src = r#"pub struct Out { pub n: i64 }
pub struct HasMap { pub m: {str: i64} }
pub struct Boxed<T> { pub v: T }
pub struct Node { pub v: i64, pub next: Node? }
struct Priv { x: i64 }
pub struct HasPriv { p: Priv }
pub struct Empty {}
"#;

    let cases: &[(&str, &str, u64)] = &[
        (
            "map_with_foreign",
            "use lib\n\npub fn bad(m: {str: lib.Out}) -> i64 { return m.len }\npub fn main() {}\n",
            3,
        ),
        (
            "foreign_with_map",
            "use lib\n\npub fn bad(x: lib.HasMap) -> i64 { return x.m.len }\npub fn main() {}\n",
            3,
        ),
        (
            "foreign_generic",
            "use lib\n\npub fn bad(x: lib.Boxed<i64>) -> i64 { return x.v }\npub fn main() {}\n",
            3,
        ),
        (
            "foreign_recursive",
            "use lib\n\npub fn bad(x: lib.Node) -> i64 { return x.v }\npub fn main() {}\n",
            3,
        ),
        (
            "foreign_private_field_type",
            "use lib\n\npub fn bad(x: lib.HasPriv) -> i64 { return 1 }\npub fn main() {}\n",
            3,
        ),
        (
            "foreign_empty_struct",
            "use lib\n\npub fn bad(x: lib.Empty) -> i64 { return 1 }\npub fn main() {}\n",
            3,
        ),
        (
            "opaque_duration",
            "use std.time\nuse lib\n\npub fn bad(d: time.Duration, x: lib.Out) -> i64 { return d.as_millis() + x.n }\npub fn main() {}\n",
            4,
        ),
        (
            "unit_param",
            "use lib\n\npub fn bad(u: ()) -> lib.Out { return lib.Out { n: 1 } }\npub fn main() {}\n",
            3,
        ),
        (
            "fn_param",
            "use lib\n\npub fn bad(f: fn(lib.Out) -> i64) -> i64 { return 0 }\npub fn main() {}\n",
            3,
        ),
        (
            "local_struct_wrapping_bad_foreign",
            "use lib\n\npub struct LocalBad { pub x: lib.HasMap }\npub fn main() {}\n",
            3,
        ),
        (
            "local_method_with_bad_foreign",
            "use lib\n\npub struct LocalOk { pub n: i64 }\nimpl LocalOk {\n    pub fn bad(self, x: lib.HasMap) -> i64 { return self.n + x.m.len }\n}\npub fn main() {}\n",
            5,
        ),
    ];

    for &(name, main_src, expected_line) in cases {
        let dir = TempDir::new(name);
        dir.write("lib.avo", lib_src);
        let main = dir.write("main.avo", main_src);
        let main_s = main.to_str().unwrap();

        // Native check must pass.
        let native = run_avocet(&["check", main_s]);
        assert!(
            native.status.success(),
            "native check failed for {name}:\n{}",
            combined(&native)
        );

        let mut reports = Vec::new();
        for cmd in ["check", "build"] {
            let out = run_avocet(&[
                cmd,
                "--target",
                "wasm32-wasip2",
                "--error-format",
                "ai-json",
                main_s,
            ]);
            assert_eq!(
                out.status.code(),
                Some(1),
                "{name} {cmd} exit code:\n{}",
                combined(&out)
            );
            let report = parse_json(&out);
            let diags = report["diagnostics"].as_array().unwrap();
            assert_eq!(diags.len(), 1, "{name} {cmd} expected 1 E4017: {report}");
            assert_eq!(diags[0]["code"], "E4017", "{name} {cmd}: {report}");
            let span = &diags[0]["spans"][0];
            assert_eq!(
                span["line"].as_u64(),
                Some(expected_line),
                "{name} {cmd} wrong line: {report}"
            );
            assert!(
                span["file"].as_str().unwrap().ends_with("main.avo"),
                "{name} {cmd} wrong file: {report}"
            );
            reports.push(report);
        }
        assert_eq!(reports[0], reports[1], "{name}: check vs build mismatch");
    }
}

#[test]
fn foreign_wit_name_collisions_report_e4027_with_both_files_in_check_and_build() {
    struct CollisionCase<'a> {
        name: &'a str,
        files: &'a [(&'a str, &'a str)],
        wit_name: &'a str,
        file_a: &'a str,
        file_b: &'a str,
    }

    let cases = [
        CollisionCase {
            name: "entry_struct_vs_foreign",
            files: &[
                ("lib.avo", "pub struct Out { pub n: i64 }\n"),
                (
                    "main.avo",
                    "use lib\npub struct LibOut { pub n: i64 }\npub fn give(x: lib.Out) -> i64 { return x.n }\npub fn main() {}\n",
                ),
            ],
            wit_name: "lib-out",
            file_a: "main.avo",
            file_b: "lib.avo",
        },
        CollisionCase {
            name: "entry_fn_vs_foreign",
            files: &[
                ("lib.avo", "pub struct Out { pub n: i64 }\n"),
                (
                    "main.avo",
                    "use lib\npub fn lib_out(x: lib.Out) -> i64 { return x.n }\npub fn main() {}\n",
                ),
            ],
            wit_name: "lib-out",
            file_a: "main.avo",
            file_b: "lib.avo",
        },
        CollisionCase {
            name: "two_foreign_modules_collide",
            files: &[
                ("a/b.avo", "pub struct C { pub n: i64 }\n"),
                ("a.avo", "pub struct B_C { pub n: i64 }\n"),
                (
                    "main.avo",
                    "use a\nuse a.b\npub fn both(x: a.B_C, y: b.C) -> i64 { return x.n + y.n }\npub fn main() {}\n",
                ),
            ],
            wit_name: "a-b-c",
            file_a: "a.avo",
            file_b: "a/b.avo",
        },
        CollisionCase {
            name: "foreign_payload_vs_entry_struct",
            files: &[
                ("lib.avo", "pub enum Step { Turn { by: i64 } }\n"),
                (
                    "main.avo",
                    "use lib\npub struct LibStepTurnPayload { pub x: i64 }\npub fn go(s: lib.Step) -> lib.Step { return s }\npub fn main() {}\n",
                ),
            ],
            wit_name: "lib-step-turn-payload",
            file_a: "main.avo",
            file_b: "lib.avo",
        },
        CollisionCase {
            name: "foreign_struct_field_collision",
            files: &[
                (
                    "lib.avo",
                    "pub struct Row { pub ab_c: i64, pub abC: i64 }\n",
                ),
                (
                    "main.avo",
                    "use lib\npub fn read(r: lib.Row) -> i64 { return r.ab_c + r.abC }\npub fn main() {}\n",
                ),
            ],
            wit_name: "ab-c",
            file_a: "lib.avo",
            file_b: "lib.avo",
        },
    ];

    for case in cases {
        let dir = TempDir::new(case.name);
        let mut main = PathBuf::new();
        for &(rel, src) in case.files {
            let p = dir.write(rel, src);
            if rel == "main.avo" {
                main = p;
            }
        }
        let main_s = main.to_str().unwrap();

        // Native check must pass.
        let native = run_avocet(&["check", main_s]);
        assert!(
            native.status.success(),
            "native check failed for {}:\n{}",
            case.name,
            combined(&native)
        );

        let mut reports = Vec::new();
        for cmd in ["check", "build"] {
            let out = run_avocet(&[
                cmd,
                "--target",
                "wasm32-wasip2",
                "--error-format",
                "ai-json",
                main_s,
            ]);
            assert_eq!(
                out.status.code(),
                Some(1),
                "{} {cmd} exit code:\n{}",
                case.name,
                combined(&out)
            );
            let report = parse_json(&out);
            let diags = report["diagnostics"].as_array().unwrap();
            assert_eq!(diags.len(), 1, "{} {cmd}: {report}", case.name);
            let d = &diags[0];
            assert_eq!(d["code"], "E4027", "{} {cmd}: {report}", case.name);
            assert!(
                d["message"].as_str().unwrap().contains(case.wit_name),
                "{} {cmd}: {report}",
                case.name
            );
            let spans = d["spans"].as_array().unwrap();
            assert_eq!(spans.len(), 2, "{} {cmd}: {report}", case.name);
            let files: Vec<String> = spans
                .iter()
                .map(|s| s["file"].as_str().unwrap().replace('\\', "/"))
                .collect();
            assert!(
                files.iter().any(|f| f.ends_with(case.file_a)),
                "{} {cmd} missing {}: {files:?}",
                case.name,
                case.file_a
            );
            assert!(
                files.iter().any(|f| f.ends_with(case.file_b)),
                "{} {cmd} missing {}: {files:?}",
                case.name,
                case.file_b
            );
            reports.push(report);
        }
        assert_eq!(
            reports[0], reports[1],
            "{}: check vs build mismatch",
            case.name
        );
    }

    // Unused foreign collisions do NOT trigger E4027 or appear in WIT.
    let dir = TempDir::new("unused_foreign_collision");
    dir.write(
        "lib.avo",
        "pub struct Out { pub n: i64 }\npub struct BadRow { pub ab_c: i64, pub abC: i64 }\n",
    );
    let main = dir.write(
        "main.avo",
        "use lib\npub struct LibOut { pub n: i64 }\nfn internal(x: lib.Out, r: lib.BadRow) -> i64 { return x.n + r.ab_c + r.abC }\npub fn main() { println(internal(lib.Out { n: 1 }, lib.BadRow { ab_c: 2, abC: 3 })) }\n",
    );
    let main_s = main.to_str().unwrap();
    let check = run_avocet(&["check", "--target", "wasm32-wasip2", main_s]);
    assert!(
        check.status.success(),
        "unused foreign collision check failed:\n{}",
        combined(&check)
    );
    let wasm = dir.path().join("unused.wasm");
    let build = run_avocet(&[
        "build",
        "--target",
        "wasm32-wasip2",
        "-o",
        wasm.to_str().unwrap(),
        main_s,
    ]);
    assert!(
        build.status.success(),
        "unused foreign collision build failed:\n{}",
        combined(&build)
    );
    let wit = fs::read_to_string(dir.path().join("unused.wit")).unwrap();
    assert!(wit.contains("record lib-out {"), "{wit}");
    assert!(!wit.contains("bad-row"), "{wit}");
}

/// Shared fields make the number of paths double per level; validation must visit each type once.
#[test]
fn wit_validation_visits_shared_types_once() {
    let mut source = "pub struct T0 {\n    pub a: i64\n}\n".to_owned();
    for i in 1..40 {
        let prev = i - 1;
        source.push_str(&format!(
            "\npub struct T{i} {{\n    pub a: T{prev}\n    pub b: T{prev}\n}}\n"
        ));
    }
    source.push_str("\npub fn f(x: T39) -> i64 {\n    return 1\n}\n");
    let dir = TempDir::new("shared_types");
    let main = dir.write("main.avo", &source);
    let out = run_avocet(&["emit-mlir", "--emit-wit", main.to_str().unwrap()]);
    assert!(out.status.success(), "{}", combined(&out));
    assert!(stdout(&out).contains("record t39"), "{}", stdout(&out));
}
