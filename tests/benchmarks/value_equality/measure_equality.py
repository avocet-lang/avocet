"""Paired benchmark and peak-memory harness for RFC-0019 structural equality workloads.

Usage:
    python measure_equality.py <baseline-dir> <candidate-dir> <clang> <output.json> [--runs 15] [--wasm]

Each directory must hold an `avocet` executable and the Release runtime it was built with
(`cargo build --release -p avocet-cli --bin avocet -p avocet-rt`). Every fixture in this folder
is built in LLVM Release (`build --release --verbose`) and Cranelift Debug (`build`) before the
first measurement, so no build runs beside a timed program. Outputs
and SHA-256 checksums are checked for identity across builds and backends, and runs alternate
after one warmup execution. Both wall-clock time (ms) and per-process peak memory (KiB) are
recorded: `wait4`/`ru_maxrss` on Linux, `PeakWorkingSetSize` on Windows.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess
import tempfile
import time

HERE = Path(__file__).resolve().parent
LLVM_FUNCTIONS = re.compile(r"\bllvm-fns=(\d+)/(\d+)\b")
MODES = {"release": ["--release", "--verbose"], "debug": []}


def run(command, *, env=None):
    return subprocess.run(command, capture_output=True, env=env)


def avocet(directory: Path) -> Path:
    for name in ("avocet", "avocet.exe"):
        candidate = directory / name
        if candidate.is_file():
            return candidate
    raise FileNotFoundError(f"no avocet executable in {directory}")


def build_native(directory: Path, work: Path, fixture: Path, mode: str, clang: Path):
    """Returns (executable or None, backend description, fallback warnings)."""
    work.mkdir(parents=True, exist_ok=True)
    suffix = ".exe" if os.name == "nt" else ""
    executable = work / f"{fixture.stem}_{mode}{suffix}"
    env = os.environ | {"AVOCET_RT_DIR": str(directory), "AVOCET_LLVM_CLANG": str(clang)}
    result = run(
        [str(avocet(directory)), "build", *MODES[mode], "-o", str(executable), str(fixture)],
        env=env,
    )
    text = (result.stdout + result.stderr).decode(errors="replace")
    if result.returncode:
        first = next((line for line in text.splitlines() if line.startswith("error")), text.strip()[:200])
        return None, f"rejected: {first}", []
    if mode == "debug":
        return executable, "Cranelift", []
    fallbacks = [line.strip() for line in text.splitlines() if "leaves '" in line or "Cranelift fallback" in line]
    if "Cranelift fallback" in text:
        return executable, "Cranelift fallback", fallbacks
    match = LLVM_FUNCTIONS.search(text)
    if not match:
        raise RuntimeError(f"no LLVM summary for {fixture} ({directory}):\n{text}")
    return executable, f"LLVM {match.group(1)}/{match.group(2)}", fallbacks


def build_wasm(directory: Path, work: Path, fixture: Path):
    """Returns (precompiled .cwasm or None, status string)."""
    work.mkdir(parents=True, exist_ok=True)
    wasm = work / f"{fixture.stem}.wasm"
    result = run(
        [str(avocet(directory)), "build", "--target=wasm32-wasip2", "-o", str(wasm), str(fixture)],
    )
    text = (result.stdout + result.stderr).decode(errors="replace")
    if result.returncode:
        first = next((line for line in text.splitlines() if "error[" in line or line.startswith("error")), text.strip()[:200])
        return None, f"rejected: {first.strip()}"
    component = wasm.with_name(f"{fixture.stem}.component.wasm")
    cwasm = work / f"{fixture.stem}.cwasm"
    compiled = run(["wasmtime", "compile", "-o", str(cwasm), str(component)])
    if compiled.returncode:
        err = compiled.stderr.decode(errors="replace")
        raise RuntimeError(f"wasmtime compile failed for {fixture}:\n{err}")
    return cwasm, "WASM (wasm32-wasip2)"


def windows_peak_rss_kib(process):
    """The peak working set of an exited child, whose handle `Popen` still holds."""
    import ctypes
    from ctypes import wintypes

    class ProcessMemoryCounters(ctypes.Structure):
        _fields_ = [
            ("cb", wintypes.DWORD),
            ("PageFaultCount", wintypes.DWORD),
            *(
                (name, ctypes.c_size_t)
                for name in (
                    "PeakWorkingSetSize",
                    "WorkingSetSize",
                    "QuotaPeakPagedPoolUsage",
                    "QuotaPagedPoolUsage",
                    "QuotaPeakNonPagedPoolUsage",
                    "QuotaNonPagedPoolUsage",
                    "PagefileUsage",
                    "PeakPagefileUsage",
                )
            ),
        ]

    query = ctypes.WinDLL("kernel32", use_last_error=True).K32GetProcessMemoryInfo
    query.argtypes = [wintypes.HANDLE, ctypes.POINTER(ProcessMemoryCounters), wintypes.DWORD]
    query.restype = wintypes.BOOL
    counters = ProcessMemoryCounters(cb=ctypes.sizeof(ProcessMemoryCounters))
    if not query(int(process._handle), ctypes.byref(counters), counters.cb):
        raise ctypes.WinError(ctypes.get_last_error())
    return counters.PeakWorkingSetSize // 1024


def run_timed_with_rss(command):
    """Executes `command` and returns (stdout_bytes, elapsed_ms, peak_rss_kib or None)."""
    start = time.perf_counter_ns()
    proc = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    out_chunks = []
    err_chunks = []
    # Read pipes while waiting via wait4 on POSIX to capture exact child ru_maxrss.
    if hasattr(os, "wait4"):
        stdout_data = proc.stdout.read()
        stderr_data = proc.stderr.read()
        proc.stdout.close()
        proc.stderr.close()
        _, status, rusage = os.wait4(proc.pid, 0)
        elapsed_ms = (time.perf_counter_ns() - start) / 1_000_000
        returncode = os.waitstatus_to_exitcode(status)
        peak_rss_kib = int(rusage.ru_maxrss)  # Linux reports KiB
    else:
        stdout_data, stderr_data = proc.communicate()
        elapsed_ms = (time.perf_counter_ns() - start) / 1_000_000
        returncode = proc.returncode
        peak_rss_kib = windows_peak_rss_kib(proc) if os.name == "nt" else None
    if returncode != 0:
        raise RuntimeError(
            f"{command} exited {returncode}:\n{stderr_data.decode(errors='replace')}"
        )
    return stdout_data.replace(b"\r\n", b"\n"), elapsed_ms, peak_rss_kib


def stats(values):
    return {
        "median": round(statistics.median(values), 3),
        "min": round(min(values), 3),
        "max": round(max(values), 3),
    }


def measure_pair(commands, runs):
    """Warms up each command once, verifies identical stdout, and runs alternating timed trials."""
    names = [name for name, cmd in commands.items() if cmd is not None]
    expected = None
    for name in names:
        out, _, _ = run_timed_with_rss(commands[name])
        if expected is None:
            expected = out
        elif out != expected:
            raise RuntimeError(
                f"output mismatch for {name}: expected {expected!r}, got {out!r}"
            )
    time_samples = {name: [] for name in names}
    rss_samples = {name: [] for name in names}
    for index in range(runs):
        order = names if index % 2 == 0 else list(reversed(names))
        for name in order:
            out, elapsed_ms, peak_rss = run_timed_with_rss(commands[name])
            if out != expected:
                raise RuntimeError(f"output changed during {name} sample {index + 1}")
            time_samples[name].append(round(elapsed_ms, 3))
            if peak_rss is not None:
                rss_samples[name].append(peak_rss)
    result = {
        "stdout": expected.decode().strip(),
        "sha256": hashlib.sha256(expected).hexdigest(),
        "samples_ms": time_samples,
        "summary_ms": {name: stats(values) for name, values in time_samples.items()},
    }
    if any(rss_samples.values()):
        result["samples_rss_kib"] = rss_samples
        result["summary_rss_kib"] = {
            name: stats(values) for name, values in rss_samples.items() if values
        }
    if len(names) == 2 and "baseline" in names and "candidate" in names:
        ratios = [c / b for b, c in zip(time_samples["baseline"], time_samples["candidate"])]
        result["paired_ratio_median"] = round(statistics.median(ratios), 4)
        result["paired_change_percent"] = round((statistics.median(ratios) - 1.0) * 100.0, 2)
    return result


def measure_wasm_single(cwasm: Path, expected_native: bytes, runs: int):
    cmd = [
        "wasmtime",
        "run",
        "--allow-precompiled",
        "--invoke",
        "wasi:cli/run.run@0.2.3()",
        str(cwasm),
    ]
    out, _, _ = run_timed_with_rss(cmd)
    if out != expected_native + b"ok\n":
        raise RuntimeError(
            f"WASM output mismatch for {cwasm.name}: expected {expected_native!r}+ok, got {out!r}"
        )
    times = []
    rss_vals = []
    for index in range(runs):
        out, elapsed_ms, peak_rss = run_timed_with_rss(cmd)
        if out != expected_native + b"ok\n":
            raise RuntimeError(f"WASM output changed during sample {index + 1}")
        times.append(round(elapsed_ms, 3))
        if peak_rss is not None:
            rss_vals.append(peak_rss)
    res = {
        "sha256": hashlib.sha256(expected_native).hexdigest(),
        "samples_ms": times,
        "summary_ms": stats(times),
    }
    if rss_vals:
        res["samples_rss_kib"] = rss_vals
        res["summary_rss_kib"] = stats(rss_vals)
    return res


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("clang", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--runs", type=int, default=15)
    parser.add_argument("--wasm", action="store_true")
    parser.add_argument("--only", default="", help="comma-separated fixture names")
    parser.add_argument("--baseline-revision", default="")
    parser.add_argument("--candidate-revision", default="")
    args = parser.parse_args()
    if args.runs < 3:
        parser.error("--runs must be at least 3")
    sides = {"baseline": args.baseline.resolve(), "candidate": args.candidate.resolve()}
    only = {name for name in args.only.split(",") if name}
    fixtures = [f for f in sorted(HERE.glob("*.avo")) if not only or f.stem in only]
    cases = {}
    with tempfile.TemporaryDirectory(prefix="avocet-value-equality-") as temp:
        work = Path(temp)
        with ThreadPoolExecutor(max_workers=4) as pool:
            native = {
                (fixture, mode, side): pool.submit(
                    build_native, directory, work / side, fixture, mode, args.clang
                )
                for fixture in fixtures
                for mode in MODES
                for side, directory in sides.items()
            }
            wasm = {
                fixture: pool.submit(build_wasm, sides["candidate"], work / "wasm", fixture)
                for fixture in fixtures
                if args.wasm
            }
        for fixture in fixtures:
            expected_stdout_bytes = None
            for mode in MODES:
                commands, backends, fallbacks = {}, {}, {}
                for side in sides:
                    exe, backend, fb = native[fixture, mode, side].result()
                    commands[side] = [str(exe)] if exe else None
                    backends[side] = backend
                    fallbacks[side] = fb
                    if side == "candidate" and mode == "release":
                        if not backend.startswith("LLVM "):
                            raise RuntimeError(f"candidate Release fell back for {fixture.stem}: {backend}")
                        k, n = backend.split()[1].split("/")
                        if k != n:
                            raise RuntimeError(
                                f"candidate Release had partial LLVM fallback for {fixture.stem}: {backend} ({fb})"
                            )
                key = f"{mode}/{fixture.stem}"
                case = {"backend": backends, "fallbacks": fallbacks}
                if any(commands.values()):
                    measured = measure_pair(commands, args.runs)
                    case |= measured
                    if expected_stdout_bytes is None:
                        expected_stdout_bytes = (measured["stdout"] + "\n").encode()
                cases[key] = case
                medians = {k: v["median"] for k, v in case.get("summary_ms", {}).items()}
                rss = {k: int(v["median"]) for k, v in case.get("summary_rss_kib", {}).items()}
                change = (
                    f" paired {case['paired_change_percent']:+.2f}%"
                    if "paired_change_percent" in case
                    else ""
                )
                print(
                    f"{key:34s} {backends} ms={medians} rss_kib={rss}{change}",
                    flush=True,
                )
            if args.wasm:
                cwasm, status = wasm[fixture].result()
                key = f"wasm/{fixture.stem}"
                case = {"backend": {"candidate": status}}
                if cwasm is not None:
                    assert expected_stdout_bytes is not None
                    case |= measure_wasm_single(cwasm, expected_stdout_bytes, args.runs)
                    print(
                        f"{key:34s} {status} ms={case['summary_ms']['median']} "
                        f"rss_kib={int(case.get('summary_rss_kib', {}).get('median', 0))}",
                        flush=True,
                    )
                else:
                    print(f"{key:34s} {status}", flush=True)
                cases[key] = case

    report = {
        "platform": platform.platform(),
        "python": platform.python_version(),
        "rustc": run(["rustc", "--version"]).stdout.decode().strip(),
        "clang": run([str(args.clang), "--version"]).stdout.decode(errors="replace").splitlines()[0],
        "wasmtime": run(["wasmtime", "--version"]).stdout.decode().strip() if args.wasm else None,
        "runs": args.runs,
        "order": "alternating",
        "baseline_revision": args.baseline_revision,
        "candidate_revision": args.candidate_revision,
        "baseline": str(sides["baseline"]),
        "candidate": str(sides["candidate"]),
        "clang_path": str(args.clang),
        "cases": cases,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
