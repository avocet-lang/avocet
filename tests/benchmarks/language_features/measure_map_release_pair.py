"""Compare the integer Map insert-and-lookup workload in two Release builds."""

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

ROOT = Path(__file__).resolve().parents[3]
FIXTURE = ROOT / "tests/benchmarks/language_features/map_int_insert_lookup.avo"
SIZES = (100_000, 1_000_000)
LLVM_FUNCTIONS = re.compile(r"\bllvm-fns=(\d+)/(\d+)\b")


def run(command, *, env=None):
    result = subprocess.run(command, capture_output=True, env=env)
    if result.returncode:
        details = (result.stdout + result.stderr).decode(errors="replace")
        raise RuntimeError(f"{command} exited {result.returncode}:\n{details}")
    return result


def avocet(release):
    for name in ("avocet", "avocet.exe"):
        candidate = release / name
        if candidate.is_file():
            return candidate
    raise FileNotFoundError(f"no avocet executable in {release}")


def build(release, work, size, clang):
    work.mkdir(parents=True, exist_ok=True)
    source = work / f"map_int_insert_lookup_{size}.avo"
    source.write_text(FIXTURE.read_text(encoding="utf-8").replace("SIZE", str(size)), encoding="utf-8")
    executable = work / (f"map_int_insert_lookup_{size}.exe" if os.name == "nt" else f"map_int_insert_lookup_{size}")
    ir = work / f"map_int_insert_lookup_{size}.ll"
    env = os.environ | {
        "AVOCET_RT_DIR": str(release),
        "AVOCET_LLVM_CLANG": str(clang),
        "AVOCET_TEST_REQUIRE_LLVM": "1",
    }
    output = run([
        str(avocet(release)), "build", "--release", "--emit-llvm-ir", str(ir),
        "-o", str(executable), str(source),
    ], env=env)
    summary = (output.stdout + output.stderr).decode(errors="replace")
    match = LLVM_FUNCTIONS.search(summary)
    if not match or match.groups() != ("2", "2"):
        raise RuntimeError(f"expected llvm-fns=2/2 for {source}:\n{summary}")
    return executable


def output(executable):
    return run([str(executable)]).stdout.replace(b"\r\n", b"\n")


def measure(programs, runs):
    expected = output(programs["baseline"])
    if expected != output(programs["candidate"]):
        raise RuntimeError("baseline and candidate outputs differ")
    samples = {name: [] for name in programs}
    for name in samples:
        output(programs[name])
    for index in range(runs):
        order = ("baseline", "candidate") if index % 2 == 0 else ("candidate", "baseline")
        for name in order:
            start = time.perf_counter_ns()
            if output(programs[name]) != expected:
                raise RuntimeError(f"output changed during {name} sample {index + 1}")
            samples[name].append((time.perf_counter_ns() - start) / 1_000_000)
    return {
        "stdout": expected.decode().strip(),
        "sha256": hashlib.sha256(expected).hexdigest(),
        "samples_ms": samples,
        "summary_ms": {
            name: {
                "median": statistics.median(values),
                "min": min(values),
                "max": max(values),
            }
            for name, values in samples.items()
        },
        "llvm_functions": {"baseline": [2, 2], "candidate": [2, 2]},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path, help="Release directory from the baseline revision")
    parser.add_argument("candidate", type=Path, help="Release directory from the candidate revision")
    parser.add_argument("clang", type=Path, help="clang used by both Release builds")
    parser.add_argument("output", type=Path, help="write raw samples to this JSON path")
    parser.add_argument("--runs", type=int, default=30)
    args = parser.parse_args()
    if args.runs < 3:
        parser.error("--runs must be at least 3")
    baseline, candidate, clang = (p.resolve() for p in (args.baseline, args.candidate, args.clang))
    cases = {}
    with tempfile.TemporaryDirectory(prefix="avocet-map-release-pair-") as temp:
        work = Path(temp)
        for size in SIZES:
            programs = {
                "baseline": build(baseline, work / "baseline", size, clang),
                "candidate": build(candidate, work / "candidate", size, clang),
            }
            cases[str(size)] = measure(programs, args.runs)
            summary = cases[str(size)]["summary_ms"]
            print(size, {k: round(v["median"], 3) for k, v in summary.items()}, flush=True)
    report = {
        "platform": platform.platform(),
        "python": platform.python_version(),
        "runs": args.runs,
        "baseline": str(baseline),
        "candidate": str(candidate),
        "clang": str(clang),
        "cases": cases,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
