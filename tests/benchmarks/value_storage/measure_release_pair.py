"""Compare the value-storage workloads (pools, lists, closures, slot reuse) in two builds.

Usage: python measure_release_pair.py <baseline-dir> <candidate-dir> <clang> <output.json>

Each directory must hold an `avocet` executable and the Release runtime it was built with
(`cargo build --release -p avocet-cli --bin avocet -p avocet-rt`). Every fixture in this folder
is built twice per directory: LLVM Release (`build --release`) and Cranelift Debug (`build`).
The script records the backend each build actually used, checks that both builds print the
same output, runs each program once, and then alternates timed runs.
"""

import argparse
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


def avocet(directory):
    for name in ("avocet", "avocet.exe"):
        candidate = directory / name
        if candidate.is_file():
            return candidate
    raise FileNotFoundError(f"no avocet executable in {directory}")


def build(directory, work, fixture, mode, clang):
    """Returns (executable or None, backend description)."""
    work.mkdir(parents=True, exist_ok=True)
    suffix = ".exe" if os.name == "nt" else ""
    executable = work / f"{fixture.stem}_{mode}{suffix}"
    env = os.environ | {"AVOCET_RT_DIR": str(directory), "AVOCET_LLVM_CLANG": str(clang)}
    result = run([str(avocet(directory)), "build", *MODES[mode], "-o", str(executable), str(fixture)], env=env)
    text = (result.stdout + result.stderr).decode(errors="replace")
    if result.returncode:
        first = next((line for line in text.splitlines() if line.startswith("error")), text.strip()[:200])
        return None, f"rejected: {first}"
    if mode == "debug":
        return executable, "Cranelift"
    if "Cranelift fallback" in text:
        return executable, "Cranelift fallback"
    match = LLVM_FUNCTIONS.search(text)
    if not match:
        raise RuntimeError(f"no LLVM summary for {fixture} ({directory}):\n{text}")
    return executable, f"LLVM {match.group(1)}/{match.group(2)}"


def output(executable):
    result = run([str(executable)])
    if result.returncode:
        raise RuntimeError(f"{executable} exited {result.returncode}:\n{result.stderr.decode(errors='replace')}")
    return result.stdout.replace(b"\r\n", b"\n")


def stats(values):
    return {"median": statistics.median(values), "min": min(values), "max": max(values)}


def measure(programs, runs):
    names = [name for name, program in programs.items() if program]
    expected = output(programs[names[0]])
    for name in names[1:]:
        if output(programs[name]) != expected:
            raise RuntimeError("baseline and candidate outputs differ")
    samples = {name: [] for name in names}
    for index in range(runs):
        order = names if index % 2 == 0 else list(reversed(names))
        for name in order:
            start = time.perf_counter_ns()
            if output(programs[name]) != expected:
                raise RuntimeError(f"output changed during {name} sample {index + 1}")
            samples[name].append((time.perf_counter_ns() - start) / 1_000_000)
    result = {
        "stdout": expected.decode().strip(),
        "sha256": hashlib.sha256(expected).hexdigest(),
        "samples_ms": samples,
        "summary_ms": {name: stats(values) for name, values in samples.items()},
    }
    if len(names) == 2:
        ratios = [c / b for b, c in zip(samples["baseline"], samples["candidate"])]
        result["paired_ratio_median"] = statistics.median(ratios)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("clang", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--runs", type=int, default=15)
    parser.add_argument("--only", default="", help="comma-separated fixture names")
    args = parser.parse_args()
    if args.runs < 3:
        parser.error("--runs must be at least 3")
    sides = {"baseline": args.baseline.resolve(), "candidate": args.candidate.resolve()}
    only = {name for name in args.only.split(",") if name}
    fixtures = [f for f in sorted(HERE.glob("*.avo")) if not only or f.stem in only]
    cases = {}
    with tempfile.TemporaryDirectory(prefix="avocet-value-storage-") as temp:
        work = Path(temp)
        for fixture in fixtures:
            for mode in MODES:
                programs, backends = {}, {}
                for side, directory in sides.items():
                    programs[side], backends[side] = build(directory, work / side, fixture, mode, args.clang)
                key = f"{mode}/{fixture.stem}"
                case = {"backend": backends}
                if any(programs.values()):
                    case |= measure(programs, args.runs)
                cases[key] = case
                medians = {k: round(v["median"], 1) for k, v in case.get("summary_ms", {}).items()}
                ratio = case.get("paired_ratio_median")
                change = f" paired {100 * (ratio - 1):+.1f}%" if ratio else ""
                print(f"{key:28s} {backends} {medians}{change}", flush=True)
    report = {
        "platform": platform.platform(),
        "python": platform.python_version(),
        "runs": args.runs,
        "order": "alternating",
        "baseline": str(sides["baseline"]),
        "candidate": str(sides["candidate"]),
        "clang": str(args.clang),
        "cases": cases,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
