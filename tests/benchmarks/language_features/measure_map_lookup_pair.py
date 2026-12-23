"""Compare pure integer Map lookup phases in two LLVM Release builds."""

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

ROOT = Path(__file__).resolve().parents[3]
FIXTURE = ROOT / "tests/benchmarks/language_features/map_scalar_lookup.avo"
SIZES = (100_000, 1_000_000)
ROUNDS = {100_000: 20, 1_000_000: 2}
LLVM_FUNCTIONS = re.compile(r"\bllvm-fns=(\d+)/(\d+)\b")
MAX_RSS = re.compile(r"AVOCET_MAX_RSS_KB=(\d+)")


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
    source = work / f"map_scalar_lookup_{size}.avo"
    contents = FIXTURE.read_text(encoding="utf-8")
    contents = contents.replace("SIZE", str(size)).replace("ROUNDS", str(ROUNDS[size]))
    source.write_text(contents, encoding="utf-8")
    executable = work / (f"map_scalar_lookup_{size}.exe" if os.name == "nt" else f"map_scalar_lookup_{size}")
    ir = work / f"map_scalar_lookup_{size}.ll"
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
    if not match or match.groups() != ("3", "5"):
        raise RuntimeError(f"expected the three Map workload functions to use LLVM for {source}:\n{summary}")
    if "timer_start" not in summary or "timer_elapsed" not in summary:
        raise RuntimeError(f"expected only timer helpers to fall back to Cranelift for {source}:\n{summary}")
    llvm_ir = ir.read_text(encoding="utf-8")
    if "@avocet_map_get_owned_v1(" not in llvm_ir:
        raise RuntimeError(f"lookup did not use the Map v1 ABI in {ir}")
    return executable, (int(match.group(1)), int(match.group(2)))


def sample(executable):
    command = [str(executable)]
    measure_rss = platform.system() == "Linux" and Path("/usr/bin/time").is_file()
    if measure_rss:
        command = ["/usr/bin/time", "-f", "AVOCET_MAX_RSS_KB=%M", *command]
    result = run(command)
    output = result.stdout.decode().splitlines()
    if len(output) != 3:
        raise RuntimeError(f"expected preparation time, lookup time and checksum: {output}")
    rss_match = MAX_RSS.search(result.stderr.decode(errors="replace"))
    rss_kb = int(rss_match.group(1)) if rss_match else None
    return (*tuple(map(int, output)), rss_kb)


def summarize(values):
    return {
        "median": statistics.median(values),
        "min": min(values),
        "max": max(values),
    }


def measure(programs, runs):
    expected = sample(programs["baseline"][0])[2]
    if sample(programs["candidate"][0])[2] != expected:
        raise RuntimeError("baseline and candidate lookup checksums differ")
    samples = {name: {"prepare_ns": [], "lookup_ns": [], "max_rss_kb": []} for name in programs}
    for index in range(runs):
        order = ("baseline", "candidate") if index % 2 == 0 else ("candidate", "baseline")
        for name in order:
            prepare_ns, lookup_ns, checksum, max_rss_kb = sample(programs[name][0])
            if checksum != expected:
                raise RuntimeError(f"{name} checksum changed during sample {index + 1}")
            samples[name]["prepare_ns"].append(prepare_ns)
            samples[name]["lookup_ns"].append(lookup_ns)
            samples[name]["max_rss_kb"].append(max_rss_kb)
    return {
        "checksum": expected,
        "samples": samples,
        "summary": {
            name: {
                metric: summarize([value for value in values if value is not None])
                if any(value is not None for value in values) else None
                for metric, values in metrics.items()
            }
            for name, metrics in samples.items()
        },
        "llvm_functions": {name: list(program[1]) for name, program in programs.items()},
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
    baseline, candidate, clang = (path.resolve() for path in (args.baseline, args.candidate, args.clang))
    cases = {}
    with tempfile.TemporaryDirectory(prefix="avocet-map-lookup-pair-") as temp:
        work = Path(temp)
        for size in SIZES:
            programs = {
                "baseline": build(baseline, work / "baseline", size, clang),
                "candidate": build(candidate, work / "candidate", size, clang),
            }
            case = measure(programs, args.runs)
            case["size"] = size
            case["rounds"] = ROUNDS[size]
            cases[str(size)] = case
            summary = case["summary"]
            print(size, {
                name: {
                    "lookup_ms": round(summary[name]["lookup_ns"]["median"] / 1_000_000, 3),
                    "max_rss_kb": round(summary[name]["max_rss_kb"]["median"])
                    if summary[name]["max_rss_kb"] else None,
                }
                for name in summary
            }, flush=True)
    report = {
        "platform": platform.platform(),
        "python": platform.python_version(),
        "runs": args.runs,
        "baseline": str(baseline),
        "candidate": str(candidate),
        "clang": str(clang),
        "fixture_sha256": hashlib.sha256(FIXTURE.read_bytes()).hexdigest(),
        "cases": cases,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
