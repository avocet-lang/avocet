"""PERF-5 (`0.1.5-w8`) Map performance, memory, and code-size measurement harness.

Measures:
1. 0.1.4 regression resolution (`v0.1.3` vs `1dee470` vs candidate `HEAD`) on
   `map_int_insert_lookup` (100k, 1M) and `map_str_insert_lookup` (50k, 500k).
2. All 7 timed RFC-0008 / PERF-5 workloads (`map_scalar_insert`, `map_scalar_lookup`,
   `map_string_lookup`, `map_record_insert`, `map_optional_lookup`, `map_cow_clone`,
   `map_nested_drop`) with separated prep/op timing, checksum verification, actual LLVM
   function selection, `@avocet_map_*_v1` IR verification, Windows peak working set (RSS),
   comparison against `1dee470` (where supported), and identical-hash/capacity Rust `HashMap`.
3. `map_memory_usage`: Avocet heap vs Rust HashMap bucket allocations, entry sizes,
   capacity, load factor, Inline/Indirect distribution, and live bytes/entry vs Rust control.
4. Descriptor/callback deduplication code-size & compile-time comparison (`1dee470` vs `HEAD`)
   across 1, 3, and 10 composite Map literals in Cranelift (`--emit-obj`) and LLVM Release.
"""

import argparse
import ctypes
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import statistics
import subprocess
import tempfile
import time

if os.name == "nt":
    from ctypes import wintypes

    # --- Windows Peak Working Set (RSS) via GetProcessMemoryInfo ---
    class PROCESS_MEMORY_COUNTERS(ctypes.Structure):
        _fields_ = [
            ("cb", wintypes.DWORD),
            ("PageFaultCount", wintypes.DWORD),
            ("PeakWorkingSetSize", ctypes.c_size_t),
            ("WorkingSetSize", ctypes.c_size_t),
            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
            ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
            ("PagefileUsage", ctypes.c_size_t),
            ("PeakPagefileUsage", ctypes.c_size_t),
        ]

ROOT = Path(__file__).resolve().parents[3]
PERF5_DIR = Path(__file__).resolve().parent
LANG_FEAT_DIR = ROOT / "tests/benchmarks/language_features"
LLVM_FNS_RE = re.compile(r"\bllvm-fns=(\d+)/(\d+)\b")
GNU_TIME = "/usr/bin/time" if os.name != "nt" and Path("/usr/bin/time").is_file() else shutil.which("time")


def run(cmd, *, env=None, cwd=None):
    res = subprocess.run(cmd, capture_output=True, env=env, cwd=cwd)
    if res.returncode != 0:
        details = (res.stdout + res.stderr).decode(errors="replace")
        raise RuntimeError(f"Command failed ({res.returncode}): {cmd}\n{details}")
    return res


def avocet_bin(release_dir: Path) -> Path:
    for name in ("avocet.exe", "avocet"):
        cand = release_dir / name
        if cand.is_file():
            return cand
    raise FileNotFoundError(f"No avocet binary in {release_dir}")


def run_with_peak_rss(cmd):
    """Runs `cmd` and returns `(stdout_bytes, wall_ns, peak_rss_kb)`."""
    if os.name == "nt":
        psapi = ctypes.windll.psapi
        psapi.GetProcessMemoryInfo.argtypes = [
            wintypes.HANDLE,
            ctypes.POINTER(PROCESS_MEMORY_COUNTERS),
            wintypes.DWORD,
        ]
        psapi.GetProcessMemoryInfo.restype = wintypes.BOOL
        t0 = time.perf_counter_ns()
        proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        stdout_b, stderr_b = proc.communicate()
        wall_ns = time.perf_counter_ns() - t0
        if proc.returncode != 0:
            raise RuntimeError(
                f"{cmd} exited {proc.returncode}:\n{(stdout_b + stderr_b).decode(errors='replace')}"
            )
        counters = PROCESS_MEMORY_COUNTERS()
        counters.cb = ctypes.sizeof(PROCESS_MEMORY_COUNTERS)
        peak_kb = None
        if psapi.GetProcessMemoryInfo(int(proc._handle), ctypes.byref(counters), counters.cb):
            peak_kb = counters.PeakWorkingSetSize // 1024
        return stdout_b.replace(b"\r\n", b"\n"), wall_ns, peak_kb

    if GNU_TIME and Path(GNU_TIME).is_file():
        with tempfile.NamedTemporaryFile(prefix="avocet_rss_", delete=False) as tf:
            rss_file = Path(tf.name)
        try:
            t0 = time.perf_counter_ns()
            res = run([GNU_TIME, "-f", "%M", "-o", str(rss_file), *cmd])
            wall_ns = time.perf_counter_ns() - t0
            raw_rss = rss_file.read_text(encoding="utf-8").strip()
            peak_kb = int(raw_rss) if raw_rss.isdigit() else None
            return res.stdout.replace(b"\r\n", b"\n"), wall_ns, peak_kb
        finally:
            rss_file.unlink(missing_ok=True)

    t0 = time.perf_counter_ns()
    res = run(cmd)
    wall_ns = time.perf_counter_ns() - t0
    return res.stdout.replace(b"\r\n", b"\n"), wall_ns, None


def summarize_ms(values_ms):
    return {
        "median_ms": round(statistics.median(values_ms), 3),
        "min_ms": round(min(values_ms), 3),
        "max_ms": round(max(values_ms), 3),
        "samples_ms": [round(v, 3) for v in values_ms],
    }


def build_avocet_release(release_dir: Path, clang: Path, source: Path, out_exe: Path, ir_path: Path):
    env = os.environ | {
        "AVOCET_RT_DIR": str(release_dir),
        "AVOCET_LLVM_CLANG": str(clang),
        "AVOCET_TEST_REQUIRE_LLVM": "1",
    }
    t0 = time.perf_counter_ns()
    res = run(
        [
            str(avocet_bin(release_dir)),
            "build",
            "--release",
            "--emit-llvm-ir",
            str(ir_path),
            "-o",
            str(out_exe),
            str(source),
        ],
        env=env,
    )
    compile_ms = (time.perf_counter_ns() - t0) / 1_000_000
    combined = (res.stdout + res.stderr).decode(errors="replace")
    m = LLVM_FNS_RE.search(combined)
    llvm_fns = [int(m.group(1)), int(m.group(2))] if m else None
    return compile_ms, llvm_fns, combined


# -------------------------------------------------------------------------------------------------
# Part 1: 0.1.4 Regression Resolution (v0.1.3 vs 1dee470 vs HEAD)
# -------------------------------------------------------------------------------------------------
REGRESSION_CASES = [
    ("map_int_insert_lookup", 100_000),
    ("map_int_insert_lookup", 1_000_000),
    ("map_str_insert_lookup", 50_000),
    ("map_str_insert_lookup", 500_000),
]


def measure_regression_resolution(v013_dir: Path, base1dee_dir: Path, head_dir: Path, clang: Path, runs: int, work: Path):
    print("\n=== Part 1: 0.1.4 Regression Resolution (v0.1.3 vs 1dee470 vs HEAD) ===", flush=True)
    results = {}
    revisions = [("v0.1.3", v013_dir), ("1dee470", base1dee_dir), ("candidate", head_dir)]

    # Startup calibration using an empty program.
    empty_src = work / "empty.avo"
    empty_src.write_text("fn main() {}\n", encoding="utf-8")
    startup_ms = {}
    for label, rdir in revisions:
        exe = work / f"empty_{label}.exe"
        ir = work / f"empty_{label}.ll"
        build_avocet_release(rdir, clang, empty_src, exe, ir)
        run_with_peak_rss([str(exe)])
        samples = [run_with_peak_rss([str(exe)])[1] / 1_000_000 for _ in range(runs)]
        startup_ms[label] = statistics.median(samples)

    for fixture_name, size in REGRESSION_CASES:
        key = f"{fixture_name}_{size}"
        template = (LANG_FEAT_DIR / f"{fixture_name}.avo").read_text(encoding="utf-8")
        src = work / f"{key}.avo"
        src.write_text(template.replace("SIZE", str(size)), encoding="utf-8")

        built = {}
        llvm_counts = {}
        for label, rdir in revisions:
            exe = work / f"{key}_{label}.exe"
            ir = work / f"{key}_{label}.ll"
            _, llvm_fns, summary = build_avocet_release(rdir, clang, src, exe, ir)
            if llvm_fns != [2, 2]:
                raise RuntimeError(f"{key} ({label}): expected llvm-fns=2/2, got {llvm_fns}:\n{summary}")
            built[label] = exe
            llvm_counts[label] = llvm_fns

        # Warmup and verify identical stdout.
        expected_out = None
        for label, _ in revisions:
            out_b, _, _ = run_with_peak_rss([str(built[label])])
            if expected_out is None:
                expected_out = out_b
            elif out_b != expected_out:
                raise RuntimeError(f"{key}: stdout mismatch for {label}: {out_b!r} vs {expected_out!r}")

        raw_ms = {label: [] for label, _ in revisions}
        rss_kb = {label: [] for label, _ in revisions}
        orders = [
            ("v0.1.3", "1dee470", "candidate"),
            ("1dee470", "candidate", "v0.1.3"),
            ("candidate", "v0.1.3", "1dee470"),
        ]
        for trial in range(runs):
            for label in orders[trial % 3]:
                out_b, wall_ns, peak_kb = run_with_peak_rss([str(built[label])])
                if out_b != expected_out:
                    raise RuntimeError(f"{key}: stdout changed for {label} on trial {trial}")
                raw_ms[label].append(wall_ns / 1_000_000)
                if peak_kb is not None:
                    rss_kb[label].append(peak_kb)

        net_ms = {
            label: [max(v - startup_ms[label], 0.0) for v in raw_ms[label]]
            for label, _ in revisions
        }
        med_v013 = statistics.median(net_ms["v0.1.3"])
        med_1dee = statistics.median(net_ms["1dee470"])
        med_cand = statistics.median(net_ms["candidate"])
        vs_v013_pct = (med_cand / med_v013 - 1.0) * 100.0
        vs_1dee_pct = (med_cand / med_1dee - 1.0) * 100.0
        results[key] = {
            "stdout": expected_out.decode().strip(),
            "sha256": hashlib.sha256(expected_out).hexdigest(),
            "llvm_functions": llvm_counts,
            "raw": {label: summarize_ms(raw_ms[label]) for label, _ in revisions},
            "startup_adjusted": {label: summarize_ms(net_ms[label]) for label, _ in revisions},
            "peak_rss_kb_median": {
                label: int(statistics.median(rss_kb[label])) if rss_kb[label] else None
                for label, _ in revisions
            },
            "candidate_vs_v013_pct": round(vs_v013_pct, 2),
            "candidate_vs_1dee470_pct": round(vs_1dee_pct, 2),
        }
        print(
            f"  {key:30s}: v0.1.3={med_v013:7.2f}ms | 1dee470={med_1dee:7.2f}ms | "
            f"HEAD={med_cand:7.2f}ms | vs v0.1.3={vs_v013_pct:+6.2f}% | vs 1dee470={vs_1dee_pct:+6.2f}% | "
            f"RSS(KiB) v013={results[key]['peak_rss_kb_median']['v0.1.3']} "
            f"1dee={results[key]['peak_rss_kb_median']['1dee470']} "
            f"HEAD={results[key]['peak_rss_kb_median']['candidate']}",
            flush=True,
        )
    return {"startup_ms": {k: round(v, 3) for k, v in startup_ms.items()}, "cases": results}


# -------------------------------------------------------------------------------------------------
# Part 2: PERF-5 7 Timed Workloads (Candidate HEAD vs 1dee470 vs Rust HashMap Control)
# -------------------------------------------------------------------------------------------------
PERF5_WORKLOADS = [
    # (name, subs, rust_args, expected_llvm_fns_head, baseline_1dee_supported)
    ("map_scalar_insert", {"SIZE": "200000"}, ["map_scalar_insert", "200000"], (3, 5), True),
    ("map_scalar_lookup", {"SIZE": "100000", "ROUNDS": "20"}, ["map_scalar_lookup", "100000", "20"], (3, 5), True),
    ("map_string_lookup", {"SIZE": "50000", "ROUNDS": "10"}, ["map_string_lookup", "50000", "10"], (4, 6), True),
    ("map_record_insert", {"SIZE": "100000"}, ["map_record_insert", "100000"], (4, 6), False),
    ("map_optional_lookup", {"SIZE": "100000", "ROUNDS": "10"}, ["map_optional_lookup", "100000", "10"], (4, 6), False),
    ("map_cow_clone", {"SIZE": "10000", "ROUNDS": "50"}, ["map_cow_clone", "10000", "50"], (4, 6), True),
    ("map_nested_drop", {"OUTER": "2000", "INNER": "50"}, ["map_nested_drop", "2000", "50"], (2, 4), True),
]


def parse_timed_output(out_b: bytes):
    lines = out_b.decode().strip().splitlines()
    if len(lines) != 3:
        raise RuntimeError(f"Expected 3 lines (prep_ns, op_ns, checksum), got: {lines}")
    return int(lines[0]), int(lines[1]), int(lines[2])


def measure_perf5_workloads(base1dee_dir: Path, head_dir: Path, clang: Path, rust_exe: Path, runs: int, work: Path):
    print("\n=== Part 2: PERF-5 7 Timed Workloads (HEAD vs 1dee470 vs Rust HashMap) ===", flush=True)
    results = {}
    for name, subs, rust_args, expected_llvm, has_1dee in PERF5_WORKLOADS:
        src_text = (PERF5_DIR / f"{name}.avo").read_text(encoding="utf-8")
        for k, v in subs.items():
            src_text = src_text.replace(k, v)
        src = work / f"{name}.avo"
        src.write_text(src_text, encoding="utf-8")

        head_exe = work / f"{name}_head.exe"
        head_ir = work / f"{name}_head.ll"
        _, head_llvm, head_summary = build_avocet_release(head_dir, clang, src, head_exe, head_ir)
        if tuple(head_llvm or ()) != expected_llvm:
            raise RuntimeError(f"{name} (HEAD): expected llvm-fns={expected_llvm}, got {head_llvm}:\n{head_summary}")
        ir_text = head_ir.read_text(encoding="utf-8")
        if "@avocet_map_new_v1(" not in ir_text:
            raise RuntimeError(f"{name}: missing @avocet_map_new_v1 in LLVM IR")
        for legacy in ("@avocet_map_new(", "@avocet_cow_map(", "@avocet_value_descriptor_v1_for_"):
            if legacy in ir_text:
                raise RuntimeError(f"{name}: unexpected legacy symbol {legacy} in LLVM IR")
        if name == "map_nested_drop":
            # Verify drop actually sits in main's timed window in LLVM IR.
            main_ir = ir_text.split("define i64 @avocet_user_main", 1)[-1]
            if "@avocet_map_drop_v1(" not in main_ir:
                raise RuntimeError(f"map_nested_drop: @avocet_map_drop_v1 not found in main IR")

        runners = [("candidate", [str(head_exe)]), ("rust_control", [str(rust_exe), *rust_args])]
        llvm_info = {"candidate": head_llvm}

        if has_1dee:
            base_exe = work / f"{name}_1dee.exe"
            base_ir = work / f"{name}_1dee.ll"
            try:
                _, base_llvm, _ = build_avocet_release(base1dee_dir, clang, src, base_exe, base_ir)
                runners.insert(0, ("1dee470", [str(base_exe)]))
                llvm_info["1dee470"] = base_llvm
            except RuntimeError as exc:
                llvm_info["1dee470_error"] = str(exc).splitlines()[0]

        # Warmup & checksum verification.
        expected_cs = None
        for label, cmd in runners:
            out_b, _, _ = run_with_peak_rss(cmd)
            _, _, cs = parse_timed_output(out_b)
            if expected_cs is None:
                expected_cs = cs
            elif cs != expected_cs:
                raise RuntimeError(f"{name}: checksum mismatch for {label}: {cs} != {expected_cs}")

        prep_samples = {label: [] for label, _ in runners}
        op_samples = {label: [] for label, _ in runners}
        rss_samples = {label: [] for label, _ in runners}

        for trial in range(runs):
            rotated = runners[trial % len(runners):] + runners[:trial % len(runners)]
            for label, cmd in rotated:
                out_b, _, peak_kb = run_with_peak_rss(cmd)
                prep_ns, op_ns, cs = parse_timed_output(out_b)
                if cs != expected_cs:
                    raise RuntimeError(f"{name}: checksum changed for {label} on trial {trial}")
                prep_samples[label].append(prep_ns / 1_000_000)
                op_samples[label].append(op_ns / 1_000_000)
                if peak_kb is not None:
                    rss_samples[label].append(peak_kb)

        head_med = statistics.median(op_samples["candidate"])
        rust_med = statistics.median(op_samples["rust_control"])
        ratio_vs_rust = head_med / rust_med if rust_med > 0 else None
        vs_1dee_pct = None
        if "1dee470" in op_samples:
            base_med = statistics.median(op_samples["1dee470"])
            vs_1dee_pct = round((head_med / base_med - 1.0) * 100.0, 2)

        results[name] = {
            "params": subs,
            "checksum": expected_cs,
            "llvm_functions": llvm_info,
            "prep": {label: summarize_ms(prep_samples[label]) for label, _ in runners},
            "op": {label: summarize_ms(op_samples[label]) for label, _ in runners},
            "peak_rss_kb_median": {
                label: int(statistics.median(rss_samples[label])) if rss_samples[label] else None
                for label, _ in runners
            },
            "candidate_vs_1dee470_pct": vs_1dee_pct,
            "candidate_vs_rust_ratio": round(ratio_vs_rust, 2) if ratio_vs_rust else None,
        }
        base_str = f"{statistics.median(op_samples['1dee470']):7.2f}ms ({vs_1dee_pct:+6.2f}%)" if "1dee470" in op_samples else "      N/A (unsupported)"
        print(
            f"  {name:22s}: 1dee470={base_str:24s} | HEAD={head_med:7.2f}ms | "
            f"Rust={rust_med:7.2f}ms ({ratio_vs_rust:.2f}x) | LLVM={head_llvm[0]}/{head_llvm[1]} | "
            f"RSS(KiB) HEAD={results[name]['peak_rss_kb_median']['candidate']}",
            flush=True,
        )
    return results


# -------------------------------------------------------------------------------------------------
# Part 3: Code Size & Compile Time (Descriptor/Callback Deduplication: 1dee470 vs HEAD)
# -------------------------------------------------------------------------------------------------
def measure_code_size_and_compile_time(base1dee_dir: Path, head_dir: Path, clang: Path, work: Path):
    print("\n=== Part 3: Descriptor/Callback Deduplication (Code Size & Compile Time) ===", flush=True)
    template = (PERF5_DIR / "code_size_fixture.avo").read_text(encoding="utf-8")
    results = {}

    for literal_count in (1, 3, 10):
        lines = []
        for i in range(literal_count):
            lines.append(f"    let m_rec_{i}: {{i64: Rec}} = {{1: Rec {{ x: {i}, name: \"r{i}\" }}}}")
            lines.append(f"    let m_opt_{i}: {{i64: str?}} = {{1: Some(\"o{i}\")}}")
            lines.append(f"    let m_tup_{i}: {{i64: (i64, str)}} = {{1: ({i}, \"t{i}\")}}")
            lines.append(f"    let m_ch_{i}: {{i64: Choice}} = {{1: Choice.Txt(\"c{i}\")}}")
            lines.append(f"    total += m_rec_{i}.len + m_opt_{i}.len + m_tup_{i}.len + m_ch_{i}.len")
        src = work / f"codesize_{literal_count}.avo"
        src.write_text(template.replace("BODY", "\n".join(lines)), encoding="utf-8")

        row = {}
        for label, rdir in (("1dee470", base1dee_dir), ("candidate", head_dir)):
            env = os.environ | {
                "AVOCET_RT_DIR": str(rdir),
                "AVOCET_LLVM_CLANG": str(clang),
                "AVOCET_TEST_REQUIRE_LLVM": "1",
            }
            # 1. Cranelift --emit-obj size & median compile time (5 runs)
            obj_path = work / f"codesize_{literal_count}_{label}.obj"
            obj_times = []
            for _ in range(5):
                t0 = time.perf_counter_ns()
                run([str(avocet_bin(rdir)), "build", "--emit-obj", "-o", str(obj_path), str(src)], env=env)
                obj_times.append((time.perf_counter_ns() - t0) / 1_000_000)
            obj_bytes = obj_path.stat().st_size

            # 2. LLVM Release IR size, descriptor globals, callback functions, & compile time (3 runs)
            exe_path = work / f"codesize_{literal_count}_{label}.exe"
            ir_path = work / f"codesize_{literal_count}_{label}.ll"
            rel_times = []
            llvm_fns = None
            for _ in range(3):
                ms, llvm_fns, _ = build_avocet_release(rdir, clang, src, exe_path, ir_path)
                rel_times.append(ms)
            ir_text = ir_path.read_text(encoding="utf-8")
            desc_globals = len(re.findall(r"@avocet\.map\.descriptor\.\d+\s*=", ir_text))
            cb_fns = len(re.findall(r"define\b[^\n]*@avocet\.map\.(?:clone|drop)\.\d+", ir_text))
            row[label] = {
                "cranelift_obj_bytes": obj_bytes,
                "cranelift_compile_ms_median": round(statistics.median(obj_times), 2),
                "llvm_ir_bytes": len(ir_text.encode("utf-8")),
                "llvm_descriptor_globals": desc_globals,
                "llvm_callback_defs": cb_fns,
                "llvm_fns": llvm_fns,
                "release_build_ms_median": round(statistics.median(rel_times), 2),
            }
        obj_delta = (row["candidate"]["cranelift_obj_bytes"] / row["1dee470"]["cranelift_obj_bytes"] - 1.0) * 100.0
        row["cranelift_obj_delta_pct"] = round(obj_delta, 2)
        results[str(literal_count)] = row
        print(
            f"  {literal_count:2d} literals (x4 types): Cranelift obj 1dee={row['1dee470']['cranelift_obj_bytes']:6d}B "
            f"-> HEAD={row['candidate']['cranelift_obj_bytes']:6d}B ({obj_delta:+6.1f}%) | "
            f"LLVM IR 1dee={row['1dee470']['llvm_ir_bytes']:6d}B -> HEAD={row['candidate']['llvm_ir_bytes']:6d}B | "
            f"descs={row['candidate']['llvm_descriptor_globals']}",
            flush=True,
        )
    return results


# -------------------------------------------------------------------------------------------------
# Part 4: Memory & Allocation Breakdown (Avocet Heap vs Rust HashMap Bucket Allocs)
# -------------------------------------------------------------------------------------------------
def measure_memory_breakdown(rust_exe: Path):
    print("\n=== Part 4: Map Memory & Allocation Breakdown (Avocet vs Rust HashMap) ===", flush=True)
    rt_out = run(
        [
            "cargo",
            "test",
            "--locked",
            "--offline",
            "--release",
            "-p",
            "avocet-rt",
            "--test",
            "rt_map_storage_tests",
            "measure_perf5_memory_and_alloc_breakdown",
            "--",
            "--ignored",
            "--nocapture",
        ],
        cwd=ROOT,
    ).stdout.decode(errors="replace")
    avocet_json = None
    for line in rt_out.splitlines():
        if line.startswith("AVOCET_PERF5_MEMORY_JSON "):
            avocet_json = json.loads(line.split(" ", 1)[1])
            break
    if avocet_json is None:
        raise RuntimeError(f"AVOCET_PERF5_MEMORY_JSON not found in avocet-rt output:\n{rt_out}")

    rust_out, _, _ = run_with_peak_rss([str(rust_exe), "map_memory_usage"])
    rust_json = json.loads(rust_out.decode().strip())
    for k, v in avocet_json["workloads"].items():
        print(
            f"  Avocet {k:20s}: policy={v['policy']:10s} entry={v['entry_bytes']:2d}B "
            f"cap={v['capacity']:7d} load={v['load_factor']:.3f} live={v['total_bytes_per_entry']:6.2f} B/e "
            f"(avocet_allocs={v['avocet_allocs']}, bucket_allocs={v['bucket_allocs']})",
            flush=True,
        )
    for k, v in rust_json.items():
        print(
            f"  Rust   {k:20s}: entry={v['entry_bytes']:2d}B cap={v['capacity']:7d} "
            f"load={v['load_factor']:.3f} live={v['bytes_per_entry']:6.2f} B/e (allocs={v['bucket_allocs']})",
            flush=True,
        )
    return {"avocet": avocet_json, "rust_control": rust_json}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("v013_release", type=Path)
    parser.add_argument("base1dee_release", type=Path)
    parser.add_argument("head_release", type=Path)
    parser.add_argument("clang", type=Path)
    parser.add_argument("output_json", type=Path)
    parser.add_argument("--runs", type=int, default=15)
    args = parser.parse_args()

    v013_dir, base1dee_dir, head_dir, clang = (
        p.resolve() for p in (args.v013_release, args.base1dee_release, args.head_release, args.clang)
    )

    with tempfile.TemporaryDirectory(prefix="avocet-perf5-") as tmp:
        work = Path(tmp)
        rust_exe = work / ("rust_control.exe" if os.name == "nt" else "rust_control")
        run(["rustc", "-O", str(PERF5_DIR / "rust_control.rs"), "-o", str(rust_exe)])

        reg = measure_regression_resolution(v013_dir, base1dee_dir, head_dir, clang, args.runs, work)
        workloads = measure_perf5_workloads(base1dee_dir, head_dir, clang, rust_exe, args.runs, work)
        codesize = measure_code_size_and_compile_time(base1dee_dir, head_dir, clang, work)
        memory = measure_memory_breakdown(rust_exe)

    report = {
        "platform": platform.platform(),
        "processor": platform.processor(),
        "python": platform.python_version(),
        "rustc": run(["rustc", "--version"]).stdout.decode().strip(),
        "clang": run([str(clang), "--version"]).stdout.decode(errors="replace").splitlines()[0],
        "head_commit": run(["git", "rev-parse", "--short", "HEAD"], cwd=ROOT).stdout.decode().strip(),
        "runs": args.runs,
        "regression_resolution": reg,
        "perf5_workloads": workloads,
        "code_size_and_compile_time": codesize,
        "memory_usage": memory,
    }
    args.output_json.parent.mkdir(parents=True, exist_ok=True)
    args.output_json.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(f"\nWrote PERF-5 measurement report to {args.output_json}", flush=True)


if __name__ == "__main__":
    main()
