#!/usr/bin/env python3
"""Verify Avocet value storage memory safety under Linux Nightly ASAN + LSan (0.1.5-w9, 0.1.6-w7).

Separates and verifies three distinct instrumentation layers with `detect_leaks=1`, over the Map
and Pool fixtures and the nine programs of the type x position matrix
(`crates/avocet-cli/tests/memory_storage_matrix_e2e.rs`, 486 cells):
1. LLVM generated code (`sanitize_address` injected into emitted `.ll` + `clang -fsanitize=address`)
   linked with ASAN-instrumented `avocet-rt`, asserting `__asan_report_*` symbols in every `.o`.
2. Cranelift AOT (`AVOCET_MAP_SLOT_CANARY=1` stack-slot canaries & 0xA5 poisoning) linked with
   ASAN-instrumented `avocet-rt`.
3. Mixed Cranelift + LLVM Release single-file fixtures and multi-package workspaces
   (`map_mixed`, `map_narrow_mixed`) where LLVM modules run with `sanitize_address`,
   Cranelift modules run with `AVOCET_MAP_SLOT_CANARY=1`, and `avocet-rt` runs with ASAN.

It then checks that creating and dropping a `Pool<Msg>` a million times does not raise the peak
resident memory over a thousand times (RFC-0025 Verification), in Debug and LLVM Release.
"""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent.parent

LLVM_FULL_FIXTURES = [
    "tests/option_test/option_more_cases.avo",
    "tests/llvm_values/closure_captures.avo",
    "tests/llvm_values/id_option_lists.avo",
    "tests/llvm_values/map_composites.avo",
    "tests/llvm_values/map_id_values.avo",
    "tests/llvm_values/map_iteration.avo",
    "tests/llvm_values/map_iteration_kinds.avo",
    "tests/llvm_values/map_narrow_json.avo",
    "tests/llvm_values/map_optional_str.avo",
    "tests/llvm_values/map_projections_contracts.avo",
    "tests/llvm_values/map_reads.avo",
    "tests/llvm_values/map_remove_scalars.avo",
    "tests/llvm_values/multiword_boxes.avo",
    "tests/llvm_values/open_bindings.avo",
    "tests/llvm_values/pinned_release.avo",
    "tests/llvm_values/pool_id_values.avo",
    "tests/llvm_values/pool_value_kinds.avo",
    "tests/llvm_values/value_eq_composites.avo",
    "tests/llvm_values/value_eq_evaluation.avo",
    "tests/llvm_values/value_eq_functions.avo",
    "tests/llvm_values/value_eq_identities.avo",
    "tests/llvm_values/value_eq_maps.avo",
    "tests/llvm_values/value_eq_payload_reads.avo",
    "tests/llvm_values/value_eq_recursive.avo",
    "tests/llvm_values/zero_sized_lists.avo",
    "tests/llvm_values/zero_sized_fields.avo",
    "tests/ui/pass/remediation_r4_async_poll.avo",
    "tests/ui/pass/remediation_r4_threads.avo",
]

MATRIX_POSITIONS = ["local", "param", "ret", "field", "tuple", "enum", "list", "pool", "closure"]

POOL_MSG_FIXTURE = "tests/benchmarks/value_storage/pool_msg.avo"
POOL_MSG_ROUNDS = (1_000, 1_000_000)
# Allowed growth of the peak resident set from 1,000 to 1,000,000 pools. Before pools released
# enum elements, the million pools left about 58 MB behind.
POOL_MSG_MAX_GROWTH_KB = 1024

MIXED_SINGLE_FIXTURES = [
    "tests/llvm_values/map_mixed.avo",
    "tests/llvm_values/map_narrow_mixed.avo",
]

MIXED_WORKSPACES = [
    ("map_mixed", "tests/workspaces/map_mixed", "app"),
    ("map_narrow_mixed", "tests/workspaces/map_narrow_mixed", "app"),
]

ALL_TYPES_LLVM_SOURCE = r"""use std.time

struct Item {
    id: i64
    tag: str
}

struct Rec {
    x: i64
    name: str
}

enum Choice {
    Red
    Num(i64)
    Txt(str)
}

struct Chain {
    val: i64
    next: Option<Chain>
}

struct Gen<T> {
    v: T
}

fn add_one(x: i64) -> i64 {
    return x + 1
}

fn test_all_types(d1: time.Duration) -> i64 {
    let mut mu: {i64: ()} = {1: ()}
    assert mu.get(1) == Some(())
    assert mu.get(9) == none
    mu[2] = ()
    assert mu.remove(1) == Some(())

    let mut mb: {i64: bool} = {1: false, 2: true}
    let snap_b = mb
    mb[1] = true
    assert snap_b[1] == false
    assert mb.remove(2) == Some(true)

    let mut m8: {i64: u8} = {1: u8(0), 2: u8(255)}
    assert m8[2] == u8(255)
    m8[1] = u8(42)
    assert m8.remove(1) == Some(u8(42))

    let mut m32: {i64: i32} = {1: i32(-7), 2: i32(1024)}
    assert m32[1] == i32(-7)
    assert m32.remove(2) == Some(i32(1024))

    let mut mf32: {i64: f32} = {1: f32(1.5), 2: f32(-0.5)}
    assert mf32[1] == f32(1.5)
    assert mf32.remove(2) == Some(f32(-0.5))

    let mut mf64: {i64: f64} = {1: 3.25}
    assert mf64[1] == 3.25

    let mut md: {i64: time.Duration} = {1: d1}
    assert md[1] == d1

    let mut ms: {str: str} = {"a": "hello" + "!"}
    let snap_s = ms
    ms["a"] = "world" + "!"
    assert snap_s["a"] == "hello!"
    assert ms["a"] == "world!"

    let mut mr: {i64: Rec} = {1: Rec { x: 10, name: "r" + "1" }}
    let snap_r = mr
    mr[1] = Rec { x: 20, name: "r" + "2" }
    let r_old = snap_r[1]
    let r_new = mr[1]
    assert r_old.x == 10
    assert r_new.x == 20

    let mut mt: {i64: (i64, str)} = {1: (7, "t" + "1")}
    let t_val = mt[1]
    assert t_val.0 == 7

    let mut mc: {i64: Choice} = {1: Choice.Red, 2: Choice.Num(5), 3: Choice.Txt("c" + "!")}
    let snap_c = mc
    mc[3] = Choice.Num(9)
    let snap_c_len = snap_c.len
    assert snap_c_len == 3

    let mut mres: {i64: Result<i64, str>} = {1: Ok(11), 2: Err("e" + "!")}
    assert mres.get(1) == Some(Ok(11))

    let mut mos: {i64: str?} = {1: Some("s" + "!"), 2: none}
    assert mos.get(1) == Some(Some("s!"))
    assert mos.get(2) == Some(none)
    assert mos.get(9) == none

    let mut moo: {i64: (i64?)?} = {1: Some(Some(5)), 2: Some(none), 3: none}
    assert moo.get(1) == Some(Some(Some(5)))
    assert moo.get(2) == Some(Some(none))
    assert moo.get(3) == Some(none)
    assert moo.get(9) == none

    let mut ml: {i64: [str]} = {1: ["a" + "1", "b" + "2"]}
    let mut mll: {i64: [[str]]} = {1: [["x" + "1"]]}
    let mut mm: {i64: {i64: str}} = {1: {10: "n" + "!"}}
    let mut mf: {i64: fn(i64) -> i64} = {1: add_one}
    assert mf[1](41) == 42

    let mut mch: {i64: Chain} = {1: Chain { val: 1, next: Some(Chain { val: 2, next: none }) }}
    let ch_val = mch[1]
    assert ch_val.val == 1

    let mut mg: {i64: Gen<str>} = {1: Gen<str> { v: "g" + "!" }}
    let g_val = mg[1]
    assert g_val.v == "g!"

    let mut pool = Pool.new<Item>()
    let id1 = pool.insert(Item { id: 100, tag: "p1" })
    let id2 = pool.insert(Item { id: 200, tag: "p2" })
    let mut mid: {i64: Id<Item>} = {1: id1, 2: id2}
    assert mid.get(1) == Some(id1)
    assert mid.remove(2) == Some(id2)

    let mut moid: {i64: Id<Item>?} = {1: Some(id1), 2: none}
    let snap_oid = moid
    assert moid.get(1) == Some(Some(id1))
    assert moid.get(2) == Some(none)
    assert moid.get(9) == none
    moid[2] = Some(id2)
    assert snap_oid.get(2) == Some(none)
    assert moid.remove(1) == Some(Some(id1))
    assert moid.remove(2) == Some(Some(id2))

    // Force HashMap growth/rehash (64+ entries) with owned strings.
    let mut big: {i64: str} = {:}
    let mut i = 0
    while i < 80 {
        big[i] = "v" + i.to_str()
        i += 1
    }
    let big_len = big.len
    assert big_len == 80
    let v79 = big[79]
    assert v79 == "v79"

    return mu.len + mb.len + m8.len + m32.len + mf32.len + mf64.len + md.len + ms.len
        + mr.len + mt.len + mc.len + mres.len + mos.len + moo.len + ml.len + mll.len
        + mm.len + mf.len + mch.len + mg.len + mid.len + moid.len + big.len
}

pub fn main() {
    println(test_all_types(time.ms(15)))
}
"""

LLVM_FNS_RE = re.compile(r"\bllvm-fns=(\d+)/(\d+)\b")


def run(cmd, *, env=None, cwd=None):
    res = subprocess.run(cmd, capture_output=True, env=env, cwd=cwd)
    if res.returncode != 0:
        out = (res.stdout + res.stderr).decode(errors="replace")
        raise RuntimeError(f"Command failed ({res.returncode}): {cmd}\n{out}")
    return res


def make_clang_asan_ir_wrapper(path: Path, real_clang: str) -> None:
    """Wrapper passed via AVOCET_LLVM_CLANG: injects `sanitize_address` into `.ll`, compiles
    with `-fsanitize=address`, and records `__asan_*` symbols found in the emitted `.o`."""
    script = (
        f"#!{sys.executable}\n"
        "import json, os, re, subprocess, sys\n"
        "from pathlib import Path\n"
        f"REAL_CLANG = {real_clang!r}\n"
        "args = list(sys.argv[1:])\n"
        "if '--version' in args:\n"
        "    sys.exit(subprocess.call([REAL_CLANG] + args))\n"
        "define_re = re.compile(r'^(define\\b.*)\\{$', re.MULTILINE)\n"
        "patched_count = 0\n"
        "obj_path = None\n"
        "for i, a in enumerate(args):\n"
        "    if a == '-o' and i + 1 < len(args):\n"
        "        obj_path = Path(args[i + 1])\n"
        "    if a.endswith('.ll') and Path(a).is_file():\n"
        "        p = Path(a)\n"
        "        text = p.read_text(encoding='utf-8')\n"
        "        def _add(m):\n"
        "            global patched_count\n"
        "            if 'sanitize_address' in m.group(1):\n"
        "                return m.group(0)\n"
        "            patched_count += 1\n"
        "            return m.group(1) + 'sanitize_address {'\n"
        "        p.write_text(define_re.sub(_add, text), encoding='utf-8')\n"
        "patched_args = ['-O1' if a == '-O3' else a for a in args]\n"
        "rc = subprocess.call([REAL_CLANG, '-fsanitize=address'] + patched_args)\n"
        "if rc != 0:\n"
        "    sys.exit(rc)\n"
        "log_path = os.environ.get('AVOCET_ASAN_OBJ_LOG')\n"
        "if log_path and obj_path and obj_path.is_file():\n"
        "    nm = subprocess.run(['nm', '-u', str(obj_path)], capture_output=True, text=True, check=True)\n"
        "    asan_syms = sorted({line.strip().split()[-1] for line in nm.stdout.splitlines() if '__asan_' in line})\n"
        "    with open(log_path, 'a', encoding='utf-8') as fh:\n"
        "        fh.write(json.dumps({'defines_patched': patched_count, 'asan_syms': asan_syms}) + '\\n')\n"
    )
    path.write_text(script, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def make_cc_asan_wrapper(path: Path, real_clang: str) -> None:
    script = f"""#!/usr/bin/env bash
exec {real_clang} -fsanitize=address -no-pie "$@" -lrt -lutil
"""
    path.write_text(script, encoding="utf-8")
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)


def read_asan_obj_log(log_path: Path) -> tuple[int, list[str]]:
    if not log_path.is_file():
        return 0, []
    defines = 0
    syms = set()
    for line in log_path.read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        rec = json.loads(line)
        defines += rec["defines_patched"]
        syms.update(rec["asan_syms"])
    return defines, sorted(syms)


def write_matrix_sources(out: Path) -> list[tuple[str, Path]]:
    """Asks the matrix test to write its nine programs, so ASAN runs the cells the test runs."""
    run(
        [
            "cargo",
            "test",
            "--locked",
            "-p",
            "avocet-cli",
            "--test",
            "memory_storage_matrix_e2e",
            "storage_matrix_sources_are_written_on_request",
        ],
        env=os.environ | {"AVOCET_STORAGE_MATRIX_OUT": str(out)},
        cwd=ROOT,
    )
    sources = [(f"storage_matrix_{p}", out / f"storage_matrix_{p}.avo") for p in MATRIX_POSITIONS]
    missing = [str(path) for _, path in sources if not path.is_file()]
    if missing:
        raise RuntimeError(f"matrix sources were not written: {missing}")
    return sources


def peak_rss_kb(executable: Path) -> tuple[str, int]:
    """Runs `executable` and returns its output and peak resident set in KiB (Linux `wait4`)."""
    proc = subprocess.Popen([str(executable)], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    out = proc.stdout.read()
    proc.stdout.close()
    _, status, usage = os.wait4(proc.pid, 0)
    proc.returncode = os.waitstatus_to_exitcode(status)
    if proc.returncode:
        raise RuntimeError(f"{executable} exited {proc.returncode}")
    return out.decode(errors="replace"), usage.ru_maxrss


def check_pool_msg_memory(avocet: Path, clang: str, work: Path) -> list[dict]:
    template = (ROOT / POOL_MSG_FIXTURE).read_text(encoding="utf-8")
    if "300000" not in template:
        raise RuntimeError(f"{POOL_MSG_FIXTURE} no longer loops 300000 times")
    results = []
    for mode, flags in (("debug", []), ("release", ["--release"])):
        peaks = {}
        for rounds in POOL_MSG_ROUNDS:
            src = work / f"pool_msg_{rounds}.avo"
            src.write_text(template.replace("300000", str(rounds)), encoding="utf-8")
            exe = work / f"pool_msg_{mode}_{rounds}"
            run(
                [str(avocet), "build", *flags, "-o", str(exe), str(src)],
                env=os.environ | {"AVOCET_LLVM_CLANG": clang, "AVOCET_TEST_REQUIRE_LLVM": "1"},
            )
            out, peak = peak_rss_kb(exe)
            if out.strip() != str(6 * rounds):
                raise RuntimeError(f"pool_msg {mode} {rounds}: unexpected output {out!r}")
            peaks[rounds] = peak
        small, large = (peaks[r] for r in POOL_MSG_ROUNDS)
        growth = large - small
        entry = {"mode": mode, "peak_kb": {str(k): v for k, v in peaks.items()}, "growth_kb": growth}
        if growth > POOL_MSG_MAX_GROWTH_KB:
            raise RuntimeError(f"Pool<Msg> {mode}: peak memory grew by {growth} KiB: {entry}")
        entry["status"] = "pass"
        results.append(entry)
        print(
            f"  [PASS] Pool<Msg> {mode:7s} peak {small} KiB ({POOL_MSG_ROUNDS[0]:,}) -> "
            f"{large} KiB ({POOL_MSG_ROUNDS[1]:,}), growth {growth} KiB",
            flush=True,
        )
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--clang", default="/usr/bin/clang")
    parser.add_argument("--avocet", default=str(ROOT / "target/debug/avocet"))
    parser.add_argument("--asan-rt-target-dir", default=str(ROOT / "target/asan-rt-external"))
    parser.add_argument("--output-json", type=Path, default=None)
    args = parser.parse_args()

    avocet = Path(args.avocet).resolve()
    if not avocet.is_file():
        run(["cargo", "build", "--locked", "-p", "avocet-cli", "--bin", "avocet", "-p", "avocet-rt"], cwd=ROOT)

    asan_rt_target = Path(args.asan_rt_target_dir).resolve()
    print("=== 1. Building ASAN-instrumented avocet-rt (nightly -Zsanitizer=address -Zexternal-clangrt) ===", flush=True)
    rt_env = os.environ | {
        "CARGO_TARGET_DIR": str(asan_rt_target),
        "RUSTFLAGS": "-Zsanitizer=address -Zexternal-clangrt",
    }
    run(
        [
            "cargo",
            "+nightly",
            "build",
            "--locked",
            "-Zbuild-std",
            "--target",
            "x86_64-unknown-linux-gnu",
            "-p",
            "avocet-rt",
        ],
        env=rt_env,
        cwd=ROOT,
    )
    asan_rt_dir = asan_rt_target / "x86_64-unknown-linux-gnu/debug"
    asan_rt_lib = asan_rt_dir / "libavocet_rt.a"
    if not asan_rt_lib.is_file():
        raise FileNotFoundError(f"Expected ASAN runtime archive at {asan_rt_lib}")

    # LSan ignores stack and register roots: a stale stack slot (such as an `ffi.pin` guard that
    # still holds a released value's address) would otherwise hide a leak.
    asan_run_env = os.environ | {
        "ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1:strict_string_checks=1:detect_stack_use_after_return=1",
        "LSAN_OPTIONS": f"suppressions={ROOT / '.github/lsan-suppressions.txt'}:use_stacks=0:use_registers=0",
    }

    report = {
        "llvm_generated_code_asan": [],
        "cranelift_canary_asan": [],
        "mixed_asan": [],
        "pool_msg_peak_memory": [],
    }

    with tempfile.TemporaryDirectory(prefix="avocet-map-asan-") as tmp:
        work = Path(tmp)
        all_types_src = work / "map_all_types_llvm.avo"
        all_types_src.write_text(ALL_TYPES_LLVM_SOURCE, encoding="utf-8")

        cc_wrapper = work / "cc_asan"
        make_cc_asan_wrapper(cc_wrapper, args.clang)
        clang_ir_wrapper = work / "clang_asan_ir.py"
        make_clang_asan_ir_wrapper(clang_ir_wrapper, args.clang)

        print("\n=== 2. LLVM Generated-Code ASAN + LSan (sanitize_address + clang -fsanitize=address) ===", flush=True)
        matrix_cases = write_matrix_sources(work / "matrix")
        # In the matrix programs, every position except `storage_matrix_ret` compiles 100% with
        # LLVM under strict `--release`. `storage_matrix_ret` intentionally keeps `clif_*` helpers
        # in Cranelift (via `--allow-cranelift-fallback`) so values also cross the LLVM/Cranelift
        # boundary under ASAN.
        mixed_matrix = {"storage_matrix_ret"}
        llvm_cases = (
            [(Path(p).stem, ROOT / p) for p in LLVM_FULL_FIXTURES]
            + [("map_all_types_llvm", all_types_src)]
            + matrix_cases
        )
        for name, src in llvm_cases:
            fallback_flag = ["--allow-cranelift-fallback"] if name in mixed_matrix else []
            clif_env = {"AVOCET_TEST_CRANELIFT_FNS": "clif_*"} if name in mixed_matrix else {}
            ref_exe = work / f"{name}_ref"
            build_ref = run(
                [str(avocet), "build", "--release", *fallback_flag, "--verbose", "-o", str(ref_exe), str(src)],
                env=os.environ | clif_env | {"AVOCET_LLVM_CLANG": args.clang, "AVOCET_TEST_REQUIRE_LLVM": "1"},
            )
            combined_ref = (build_ref.stdout + build_ref.stderr).decode(errors="replace")
            m = LLVM_FNS_RE.search(combined_ref)
            if name in mixed_matrix:
                if not m or "'llvm_" in combined_ref:
                    raise RuntimeError(f"{name}: an llvm_* cell fell back to Cranelift:\n{combined_ref}")
            elif not m or m.group(1) != m.group(2):
                raise RuntimeError(f"{name}: expected 100% LLVM lowering, got:\n{combined_ref}")
            llvm_fns = f"{m.group(1)}/{m.group(2)}"
            ref_out = run([str(ref_exe)]).stdout.decode(errors="replace")

            log_path = work / f"{name}_asan_obj.jsonl"
            ir_path = work / f"{name}.ll"
            asan_exe = work / f"{name}_llvm_asan"
            build_asan = run(
                [
                    str(avocet),
                    "build",
                    "--release",
                    *fallback_flag,
                    "--emit-llvm-ir",
                    str(ir_path),
                    "-o",
                    str(asan_exe),
                    str(src),
                ],
                env=os.environ | clif_env | {
                    "AVOCET_CC": str(cc_wrapper),
                    "AVOCET_RT_DIR": str(asan_rt_dir),
                    "AVOCET_LLVM_CLANG": str(clang_ir_wrapper),
                    "AVOCET_ASAN_OBJ_LOG": str(log_path),
                    "AVOCET_TEST_REQUIRE_LLVM": "1",
                },
            )
            combined_asan = (build_asan.stdout + build_asan.stderr).decode(errors="replace")
            m2 = LLVM_FNS_RE.search(combined_asan)
            if not m2 or f"{m2.group(1)}/{m2.group(2)}" != llvm_fns:
                raise RuntimeError(f"{name} (ASAN): expected llvm-fns={llvm_fns}, got:\n{combined_asan}")
            if name == "map_all_types_llvm":
                if "@avocet_native_test_all_types" not in ir_path.read_text(encoding="utf-8"):
                    raise RuntimeError("map_all_types_llvm: test_all_types was not lowered to LLVM IR")

            fn_count, asan_syms = read_asan_obj_log(log_path)
            if fn_count == 0 or not any(
                s.startswith("__asan_report_") or s.startswith("__asan_stack_malloc") for s in asan_syms
            ):
                raise RuntimeError(
                    f"{name}: expected LLVM ASAN instrumentation symbols, got defines={fn_count}, syms={asan_syms}"
                )

            asan_out = run([str(asan_exe)], env=asan_run_env).stdout.decode(errors="replace")
            if asan_out != ref_out:
                raise RuntimeError(f"{name} LLVM-ASAN output mismatch: {asan_out!r} != {ref_out!r}")

            entry = {
                "name": name,
                "llvm_fns": llvm_fns,
                "instrumented_defines": fn_count,
                "asan_symbols_count": len(asan_syms),
                "has_load_store_checks": any(s.startswith("__asan_report_") for s in asan_syms),
                "has_stack_checks": any(s.startswith("__asan_stack_malloc") for s in asan_syms),
                "status": "pass",
            }
            report["llvm_generated_code_asan"].append(entry)
            print(
                f"  [PASS] {name:24s} llvm-fns={llvm_fns:6s} defines={fn_count:2d} "
                f"asan_syms={len(asan_syms):2d} (load/store={entry['has_load_store_checks']}, stack={entry['has_stack_checks']})",
                flush=True,
            )

        print("\n=== 3. Cranelift AOT (AVOCET_MAP_SLOT_CANARY=1) + ASAN Runtime + LSan ===", flush=True)
        clif_cases = llvm_cases + [(Path(p).stem, ROOT / p) for p in MIXED_SINGLE_FIXTURES]
        for name, src in clif_cases:
            ref_exe = work / f"{name}_clif_ref"
            run([str(avocet), "build", "-o", str(ref_exe), str(src)])
            ref_out = run([str(ref_exe)]).stdout.decode(errors="replace")

            asan_exe = work / f"{name}_clif_asan"
            run(
                [str(avocet), "build", "-o", str(asan_exe), str(src)],
                env=os.environ | {
                    "AVOCET_CC": str(cc_wrapper),
                    "AVOCET_RT_DIR": str(asan_rt_dir),
                    "AVOCET_MAP_SLOT_CANARY": "1",
                },
            )
            asan_out = run([str(asan_exe)], env=asan_run_env).stdout.decode(errors="replace")
            if asan_out != ref_out:
                raise RuntimeError(f"{name} Cranelift-ASAN output mismatch: {asan_out!r} != {ref_out!r}")
            report["cranelift_canary_asan"].append({"name": name, "status": "pass"})
            print(f"  [PASS] {name:24s} (Cranelift canary + ASAN runtime + LSan)", flush=True)

        print("\n=== 4. Pool<Msg> peak memory: 1,000 vs 1,000,000 create-and-drop rounds ===", flush=True)
        report["pool_msg_peak_memory"] = check_pool_msg_memory(avocet, args.clang, work)

        print("\n=== 5. Mixed Cranelift(canary) + LLVM(sanitize_address) + ASAN Runtime + LSan ===", flush=True)
        for rel_path in MIXED_SINGLE_FIXTURES:
            src = ROOT / rel_path
            name = src.stem
            ref_exe = work / f"{name}_mix_ref"
            run(
                [str(avocet), "build", "--release", "--allow-cranelift-fallback", "-o", str(ref_exe), str(src)],
                env=os.environ | {
                    "AVOCET_LLVM_CLANG": args.clang,
                    "AVOCET_TEST_REQUIRE_LLVM": "1",
                    "AVOCET_TEST_CRANELIFT_FNS": "clif_*",
                },
            )
            ref_out = run([str(ref_exe)]).stdout.decode(errors="replace")

            log_path = work / f"{name}_mix_asan_obj.jsonl"
            ir_path = work / f"{name}_mix.ll"
            mix_exe = work / f"{name}_mix_asan"
            build_res = run(
                [
                    str(avocet),
                    "build",
                    "--release",
                    "--allow-cranelift-fallback",
                    "--emit-llvm-ir",
                    str(ir_path),
                    "-o",
                    str(mix_exe),
                    str(src),
                ],
                env=os.environ | {
                    "AVOCET_CC": str(cc_wrapper),
                    "AVOCET_RT_DIR": str(asan_rt_dir),
                    "AVOCET_LLVM_CLANG": str(clang_ir_wrapper),
                    "AVOCET_ASAN_OBJ_LOG": str(log_path),
                    "AVOCET_MAP_SLOT_CANARY": "1",
                    "AVOCET_TEST_REQUIRE_LLVM": "1",
                    "AVOCET_TEST_CRANELIFT_FNS": "clif_*",
                },
            )
            combined = (build_res.stdout + build_res.stderr).decode(errors="replace")
            m = LLVM_FNS_RE.search(combined)
            llvm_fns = f"{m.group(1)}/{m.group(2)}" if m else "unknown"
            fn_count, asan_syms = read_asan_obj_log(log_path)
            if fn_count == 0 or not any(
                s.startswith("__asan_report_") or s.startswith("__asan_stack_malloc") for s in asan_syms
            ):
                raise RuntimeError(f"{name}: missing LLVM ASAN symbols in mixed build: {asan_syms}")
            asan_out = run([str(mix_exe)], env=asan_run_env).stdout.decode(errors="replace")
            if asan_out != ref_out:
                raise RuntimeError(f"{name} mixed-ASAN output mismatch: {asan_out!r} != {ref_out!r}")
            report["mixed_asan"].append({
                "name": name,
                "kind": "single",
                "llvm_fns": llvm_fns,
                "instrumented_defines": fn_count,
                "asan_symbols_count": len(asan_syms),
                "status": "pass",
            })
            print(
                f"  [PASS] {name:24s} (single mixed llvm-fns={llvm_fns}, defines={fn_count}, asan_syms={len(asan_syms)}, ASAN+LSan)",
                flush=True,
            )

        for name, ws_rel, pkg in MIXED_WORKSPACES:
            ws_copy = work / f"ws_{name}"
            shutil.copytree(ROOT / ws_rel, ws_copy)
            manifest = ws_copy / "Avocet.toml"
            ws_clif_fns = (
                "producer.make,producer.read"
                if name == "map_mixed"
                else "producer.make_bool,producer.check_bool,producer.make_float,producer.check_float"
            )

            ref_exe = work / f"ws_{name}_ref"
            run(
                [str(avocet), "build", "--release", "--allow-cranelift-fallback", "--manifest-path", str(manifest), "-p", pkg, "-o", str(ref_exe)],
                env=os.environ | {
                    "AVOCET_LLVM_CLANG": args.clang,
                    "AVOCET_TEST_REQUIRE_LLVM": "1",
                    "AVOCET_TEST_CRANELIFT_FNS": ws_clif_fns,
                },
            )
            ref_out = run([str(ref_exe)]).stdout.decode(errors="replace")

            # Clean any workspace cache in the temp copy so clang_ir_wrapper instruments every LLVM module fresh.
            shutil.rmtree(ws_copy / ".avocet", ignore_errors=True)
            shutil.rmtree(ws_copy / "target", ignore_errors=True)
            log_path = work / f"ws_{name}_asan_obj.jsonl"
            mix_exe = work / f"ws_{name}_asan"
            build_res = run(
                [str(avocet), "build", "--release", "--allow-cranelift-fallback", "--manifest-path", str(manifest), "-p", pkg, "-o", str(mix_exe)],
                env=os.environ | {
                    "AVOCET_CC": str(cc_wrapper),
                    "AVOCET_RT_DIR": str(asan_rt_dir),
                    "AVOCET_LLVM_CLANG": str(clang_ir_wrapper),
                    "AVOCET_ASAN_OBJ_LOG": str(log_path),
                    "AVOCET_MAP_SLOT_CANARY": "1",
                    "AVOCET_TEST_REQUIRE_LLVM": "1",
                    "AVOCET_TEST_CRANELIFT_FNS": ws_clif_fns,
                },
            )
            combined = (build_res.stdout + build_res.stderr).decode(errors="replace")
            m = LLVM_FNS_RE.search(combined)
            llvm_fns = f"{m.group(1)}/{m.group(2)}" if m else "unknown"
            fn_count, asan_syms = read_asan_obj_log(log_path)
            if fn_count == 0 or not any(
                s.startswith("__asan_report_") or s.startswith("__asan_stack_malloc") for s in asan_syms
            ):
                raise RuntimeError(f"ws/{name}: missing LLVM ASAN symbols in workspace build: {asan_syms}")
            asan_out = run([str(mix_exe)], env=asan_run_env).stdout.decode(errors="replace")
            if asan_out != ref_out:
                raise RuntimeError(f"ws/{name} mixed-ASAN output mismatch: {asan_out!r} != {ref_out!r}")
            report["mixed_asan"].append({
                "name": name,
                "kind": "workspace",
                "llvm_fns": llvm_fns,
                "instrumented_defines": fn_count,
                "asan_symbols_count": len(asan_syms),
                "status": "pass",
            })
            print(
                f"  [PASS] ws/{name:21s} (workspace mixed llvm-fns={llvm_fns}, defines={fn_count}, asan_syms={len(asan_syms)}, ASAN+LSan)",
                flush=True,
            )

    if args.output_json:
        args.output_json.parent.mkdir(parents=True, exist_ok=True)
        args.output_json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"\nWrote ASAN verification summary to {args.output_json}", flush=True)

    print("\nALL VALUE STORAGE ASAN + LSAN CHECKS PASSED (0 errors, 0 leaks, no Pool<Msg> growth).", flush=True)


if __name__ == "__main__":
    main()
