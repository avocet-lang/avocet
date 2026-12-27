//! Enum and tuple boxes and closure captures take each value at its own width (RFC-0025 stage
//! 4), so two-word `Id<T>` and `Id<T>?` work in them in the JIT, Debug, Release and WASM.
//!
//! - `tests/llvm_values/multiword_boxes.avo`: enum, generic enum, struct variant, `Result` and
//!   tuple payloads, with copies, equality, literal `none` and stale handles.
//! - `tests/llvm_values/id_option_lists.avo`: `[Id<T>?]` in every list operation and position.
//! - `tests/llvm_values/closure_captures.avo`: handle, narrow, float, `()` and heap captures.
//! - `tests/wasm/multiword_payloads.avo`, `tests/wasm/narrow_boundary.avo`: the offsets of the
//!   WASM backend and of the component boundary.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BOXES: &str = "quit\none/s1\n-4/one/two/x2\n4/one/none/y\nr3/one/9\nq/none/8\n\
    true\nfalse\ntrue\nfalse\none z4\nnone one\n7 one t7 true\n8 two t8 none\n\
    true\nfalse\ntrue\ne5\ngone/stale\n";
const LISTS: &str = "2 true false true\n5 true true\ntrue true 1\ntrue true\n1 2\n1 true\n\
    1 false\ntrue false\n1 false\n2 true\ntrue\ntrue true 2\ntrue\n0.5\n\
    none\nnone\nnone\none\n0\n";
const CLOSURES: &str = "one one s1\none none s2\n3999930034\n16\n25\n10\n1\n2\n3\n1\n\
    true false\ngone gone s1\n";

fn avocet() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_avocet"));
    command.env("AVOCET_STRICT_ALLOC_AUDIT", "1");
    command
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests")
        .join(name)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("avocet_boxes_{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn text(output: &Output) -> String {
    format!(
        "{:?}\n{}{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_prints(output: &Output, expected: &str) {
    assert!(output.status.success(), "{}", text(output));
    let stdout = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
    assert_eq!(stdout, expected, "{}", text(output));
}

/// Runs `source` under the strict allocation audit: as a Release executable, which must leave
/// exactly `fallbacks` functions to Cranelift, or with the JIT (also with slot canaries) and as
/// a Debug executable.
fn check_program_with_clif(
    name: &str,
    source: &str,
    expected: &str,
    fallbacks: usize,
    cranelift_fns: Option<&str>,
    release: bool,
) {
    let dir = scratch(&format!("{name}_{release}"));
    let path = dir.join("main.avo");
    fs::write(&path, source).unwrap();
    let canaries: &[bool] = if release { &[] } else { &[false, true] };
    for &canary in canaries {
        let mut run = avocet();
        if canary {
            run.env("AVOCET_MAP_SLOT_CANARY", "1");
        }
        assert_prints(&run.arg("run").arg(&path).output().unwrap(), expected);
    }
    let exe = dir.join(format!("{release}{}", std::env::consts::EXE_SUFFIX));
    let mut build = avocet();
    build.arg("build");
    if release {
        build.args(["--release", "--verbose"]);
        if fallbacks > 0 {
            build.arg("--allow-cranelift-fallback");
        }
        if let Some(fns) = cranelift_fns {
            build.env("AVOCET_TEST_CRANELIFT_FNS", fns);
        }
    }
    let out = build.arg("-o").arg(&exe).arg(&path).output().unwrap();
    assert!(out.status.success(), "{}", text(&out));
    if release {
        if text(&out).contains("LLVM -O3:") {
            let left = text(&out)
                .lines()
                .filter(|l| l.trim_start().starts_with('\'') && l.contains("' ("))
                .count();
            assert_eq!(left, fallbacks, "{}", text(&out));
        } else {
            assert!(
                std::env::var_os("AVOCET_TEST_REQUIRE_LLVM").is_none(),
                "{}",
                text(&out)
            );
        }
    }
    let run = Command::new(&exe)
        .env("AVOCET_STRICT_ALLOC_AUDIT", "1")
        .output()
        .unwrap();
    assert_prints(&run, expected);
    fs::remove_dir_all(&dir).unwrap();
}

fn check_program(name: &str, source: &str, expected: &str, release: bool) {
    check_program_with_clif(name, source, expected, 0, None, release);
}

fn read(name: &str) -> String {
    fs::read_to_string(fixture(name))
        .unwrap()
        .replace("\r\n", "\n")
}

#[test]
fn enum_and_tuple_boxes_hold_two_word_payloads() {
    let source = read("llvm_values/multiword_boxes.avo");
    check_program("payloads", &source, BOXES, false);
}

#[test]
fn enum_and_tuple_boxes_hold_two_word_payloads_in_llvm_release() {
    let source = read("llvm_values/multiword_boxes.avo");
    check_program("payloads", &source, BOXES, true);
}

#[test]
fn lists_of_optional_ids_work_in_every_operation() {
    let source = read("llvm_values/id_option_lists.avo");
    check_program("lists", &source, LISTS, false);
}

#[test]
fn lists_of_optional_ids_work_in_every_operation_in_llvm_release() {
    let source = read("llvm_values/id_option_lists.avo");
    check_program("lists", &source, LISTS, true);
}

#[test]
fn closures_capture_every_width() {
    let source = read("llvm_values/closure_captures.avo");
    check_program("closures", &source, CLOSURES, false);
}

#[test]
fn closures_capture_every_width_in_llvm_release() {
    let source = read("llvm_values/closure_captures.avo");
    check_program("closures", &source, CLOSURES, true);
}

/// Pin `show` to Cranelift so it reads the boxes that LLVM code built.
#[test]
fn llvm_and_cranelift_share_boxes() {
    let boxes = read("llvm_values/multiword_boxes.avo");
    check_program_with_clif("mixed_boxes", &boxes, BOXES, 1, Some("show"), false);
}

#[test]
fn llvm_and_cranelift_share_boxes_in_llvm_release() {
    let boxes = read("llvm_values/multiword_boxes.avo");
    check_program_with_clif("mixed_boxes", &boxes, BOXES, 1, Some("show"), true);
}

/// The same for closure environments.
#[test]
fn llvm_and_cranelift_share_closure_environments() {
    let closures = read("llvm_values/closure_captures.avo");
    check_program_with_clif(
        "mixed_closures",
        &closures,
        CLOSURES,
        1,
        Some("$closure$6"),
        false,
    );
}

#[test]
fn llvm_and_cranelift_share_closure_environments_in_llvm_release() {
    let closures = read("llvm_values/closure_captures.avo");
    check_program_with_clif(
        "mixed_closures",
        &closures,
        CLOSURES,
        1,
        Some("$closure$6"),
        true,
    );
}

/// `pop` and `remove` produce an optional of the element, whatever the enclosing function
/// returns.
#[test]
fn list_removal_results_do_not_take_the_width_of_the_enclosing_function() {
    check_program(
        "removal",
        "fn total() -> f64 {\n    let mut l = [1, 2, 3]\n    l.insert(0, 9)\n    let a = l.pop() ?? 0\n    let b = l.remove(0) ?? 0\n    l.clear()\n    return 0.5 + f64(a + b + l.len())\n}\n\nfn last(a: Id<i64>) -> Id<i64>? {\n    let mut ids = [a]\n    let mut n = [1.5, 2.5]\n    n.insert(1, 4.5)\n    println(n.pop() ?? 0.0)\n    n.clear()\n    return ids.pop()\n}\n\npub fn main() {\n    let mut p = Pool.new<i64>()\n    let a = p.insert(4)\n    println(total())\n    println(p.get(last(a) ?? a) ?? -1)\n}\n",
        "12.5\n2.5\n4\n",
        false,
    );
}

#[test]
fn list_removal_results_do_not_take_the_width_of_the_enclosing_function_in_llvm_release() {
    check_program(
        "removal",
        "fn total() -> f64 {\n    let mut l = [1, 2, 3]\n    l.insert(0, 9)\n    let a = l.pop() ?? 0\n    let b = l.remove(0) ?? 0\n    l.clear()\n    return 0.5 + f64(a + b + l.len())\n}\n\nfn last(a: Id<i64>) -> Id<i64>? {\n    let mut ids = [a]\n    let mut n = [1.5, 2.5]\n    n.insert(1, 4.5)\n    println(n.pop() ?? 0.0)\n    n.clear()\n    return ids.pop()\n}\n\npub fn main() {\n    let mut p = Pool.new<i64>()\n    let a = p.insert(4)\n    println(total())\n    println(p.get(last(a) ?? a) ?? -1)\n}\n",
        "12.5\n2.5\n4\n",
        true,
    );
}

/// Builds `source` for WASI and runs `script` on the core module, whose path is
/// `process.argv[1]`. Returns `None` when there is no Node.js outside CI.
fn run_in_node(name: &str, source: &Path, script: &str) -> Option<Output> {
    let dir = scratch(name);
    let wasm = dir.join("module.wasm");
    let build = avocet()
        .args(["build", "--target=wasm32-wasip2", "-o"])
        .arg(&wasm)
        .arg(source)
        .output()
        .unwrap();
    assert!(build.status.success(), "{}", text(&build));
    let node_ok = Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success());
    assert!(
        node_ok || std::env::var("CI").is_err(),
        "node.js runtime expected for WASM host verification"
    );
    let run = node_ok.then(|| {
        Command::new("node")
            .args(["--input-type=module", "-e", script])
            .arg(&wasm)
            .output()
            .unwrap()
    });
    fs::remove_dir_all(&dir).unwrap();
    run
}

const RUN_START: &str = "import fs from 'node:fs';
    let memory;
    const wasi = {
        fd_write(fd, iovs, count, written) {
            const view = new DataView(memory.buffer);
            let total = 0;
            for (let i = 0; i < count; i++) {
                const at = view.getUint32(iovs + 8 * i, true);
                const len = view.getUint32(iovs + 8 * i + 4, true);
                process.stdout.write(Buffer.from(memory.buffer.slice(at, at + len)));
                total += len;
            }
            view.setUint32(written, total, true);
            return 0;
        },
    };
    const wasi_snapshot_preview1 =
        new Proxy(wasi, { get: (host, name) => host[name] ?? (() => 0) });
    const { instance } = await WebAssembly.instantiate(
        fs.readFileSync(process.argv[1]), { wasi_snapshot_preview1 });
    memory = instance.exports.memory;
    instance.exports._start();";

#[test]
fn webassembly_reads_payloads_at_the_offsets_native_code_uses() {
    for (name, start) in [
        ("multiword_payloads", "73985\n2731\n"),
        ("narrow_boundary", "1774 44 256\n"),
    ] {
        let source = fixture(&format!("wasm/{name}.avo"));
        let native = avocet().arg("run").arg(&source).output().unwrap();
        assert!(native.status.success(), "{}", text(&native));
        let expected = String::from_utf8_lossy(&native.stdout).replace("\r\n", "\n");
        assert!(expected.starts_with(start), "{expected}");
        if let Some(run) = run_in_node(name, &source, RUN_START) {
            assert_prints(&run, &expected);
        }
    }
}

/// The adapters of the component exports translate between the WIT layout and the Avocet layout
/// of records, tuples, lists and variants with values narrower than a word.
#[test]
fn component_exports_translate_narrow_fields() {
    let script = "import fs from 'node:fs';
        const { instance } = await WebAssembly.instantiate(fs.readFileSync(process.argv[1]),
            { wasi_snapshot_preview1: new Proxy({}, { get: () => () => 0 }) });
        const all = instance.exports;
        const memory = all.memory;
        const f = name => all[Object.keys(all).find(key =>
            key.endsWith('#' + name) && !key.startsWith('cabi_post_'))];
        const view = () => new DataView(memory.buffer);
        console.log(f('total')(2, -2, -3, 4n), f('pair')(5, -6));
        let at = f('make-part')(2);
        console.log(view().getInt32(at, true), view().getInt32(at + 4, true),
            view().getInt8(at + 8), view().getBigInt64(at + 16, true));
        at = f('octets')();
        console.log(new Uint8Array(memory.buffer, view().getUint32(at, true), view().getUint32(at + 4, true)).join(' '));
        const bytes = all.cabi_realloc(0, 0, 1, 5);
        new Uint8Array(memory.buffer).set([250, 1, 2, 3, 4], bytes);
        console.log(f('sum-octets')(bytes, 5));
        at = f('make-step')(1n);
        console.log(view().getUint8(at), view().getInt32(at + 4, true), view().getInt8(at + 8));
        at = f('make-step')(2n);
        console.log(view().getUint8(at), view().getInt16(at + 4, true), view().getUint8(at + 6));
        console.log(f('measure')(0, 0, 0), f('measure')(1, -70000, -5), f('measure')(2, -300, 1));";
    let source = fixture("wasm/narrow_boundary.avo");
    if let Some(run) = run_in_node("boundary", &source, script) {
        assert_prints(
            &run,
            "1774n 44n\n2 -2 -3 4n\n1 2 253\n260n\n1 -70000 -5\n2 -300 1\n\
             1n -700005n -300n\n",
        );
    }
}
