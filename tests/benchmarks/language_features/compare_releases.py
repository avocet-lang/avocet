"""Compare language-feature benchmarks between two Avocet Release builds.

Usage: python compare_releases.py <previous-release-dir> <candidate-release-dir> <clang> <output-dir>

Each input directory must contain `avocet.exe` and its matching Release runtime. The script
builds the same fixtures with both compilers, alternates timed runs, and writes `results.json`.
"""

import argparse
import hashlib
import json
import os
import pathlib
import platform
import statistics
import subprocess
import sys
import time

from measure_baseline import EMPTY, SIZES, avocet_bin, build, run


def output(program):
    return run([program], cwd=program.parent).stdout.replace(b"\r\n", b"\n")


def measure_pair(programs, runs):
    baseline, candidate = programs
    baseline_output, candidate_output = output(baseline), output(candidate)
    if baseline_output != candidate_output:
        raise RuntimeError(
            f"Output differs between releases:\n"
            f"baseline={baseline_output!r}\ncandidate={candidate_output!r}"
        )
    samples = [[], []]
    for trial in range(runs):
        order = (0, 1) if trial % 2 == 0 else (1, 0)
        for index in order:
            start = time.perf_counter_ns()
            actual = output(programs[index])
            samples[index].append((time.perf_counter_ns() - start) / 1_000_000)
            if actual != baseline_output:
                raise RuntimeError(f"Output changed during run {trial + 1}")
    return baseline_output, samples


def summary(samples):
    return {
        "median_ms": round(statistics.median(samples), 3),
        "min_ms": round(min(samples), 3),
        "max_ms": round(max(samples), 3),
        "samples_ms": [round(sample, 3) for sample in samples],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=pathlib.Path, help="previous release CLI and runtime directory")
    parser.add_argument("candidate", type=pathlib.Path, help="candidate release CLI and runtime directory")
    parser.add_argument("clang", type=pathlib.Path, help="path to clang used for both builds")
    parser.add_argument("output", type=pathlib.Path, help="new output directory for results.json and build logs")
    parser.add_argument("--runs", type=int, default=15)
    parser.add_argument("--case", action="append", help="compare only this fixture (repeatable)")
    parser.add_argument("--baseline-revision", help="tag or commit for the previous release")
    parser.add_argument("--candidate-revision", help="tag or commit for the candidate")
    args = parser.parse_args()
    if args.runs < 3:
        parser.error("--runs must be at least 3")
    baseline, candidate, clang, work = (
        path.resolve() for path in (args.baseline, args.candidate, args.clang, args.output)
    )
    work.mkdir(parents=True, exist_ok=False)

    fixtures = {"empty": EMPTY["avo"]}
    for name, sizes in SIZES.items():
        source = (pathlib.Path(__file__).resolve().parent / f"{name}.avo").read_text(encoding="utf-8")
        for size in sizes:
            fixtures[f"{name}_{size}"] = source.replace("SIZE", str(size))
    if args.case:
        unknown = set(args.case) - fixtures.keys()
        if unknown:
            parser.error(f"unknown case(s): {', '.join(sorted(unknown))}")
        fixtures = {"empty": fixtures["empty"], **{name: fixtures[name] for name in args.case}}

    built = {}
    for name, source in fixtures.items():
        programs = []
        llvm_counts = []
        for label, release in (("baseline", baseline), ("candidate", candidate)):
            os.environ.update(AVOCET_RT_DIR=str(release), AVOCET_LLVM_CLANG=str(clang))
            program, llvm = build(work, release, clang, f"{label}_{name}", "avo", source)
            programs.append(program)
            llvm_counts.append(llvm)
        built[name] = (programs, llvm_counts)

    _, startup_samples = measure_pair(built["empty"][0], args.runs)
    startup_ms = [statistics.median(samples) for samples in startup_samples]
    results = {}
    print("| case | input | baseline ms | candidate ms | change | LLVM baseline/candidate |")
    print("| --- | ---: | ---: | ---: | ---: | --- |")
    for name, (programs, llvm_counts) in built.items():
        if name == "empty":
            continue
        stdout, samples = measure_pair(programs, args.runs)
        net_samples = [
            [max(value - startup_ms[index], 0.0) for value in samples[index]]
            for index in range(2)
        ]
        medians = [statistics.median(values) for values in net_samples]
        change = (medians[1] / medians[0] - 1) * 100 if medians[0] else 0.0
        result = {
            "stdout": stdout.decode(),
            "sha256": hashlib.sha256(stdout).hexdigest(),
            "llvm_functions": {"baseline": llvm_counts[0], "candidate": llvm_counts[1]},
            "baseline": summary(samples[0]),
            "candidate": summary(samples[1]),
            "startup_adjusted": {
                "baseline": summary(net_samples[0]),
                "candidate": summary(net_samples[1]),
                "change_percent": round(change, 2),
            },
        }
        results[name] = result
        case, _, size = name.rpartition("_")
        if not size.isdecimal():
            case, size = name, "—"
        print(
            f"| `{case}` | {size} | {medians[0]:.3f} | {medians[1]:.3f} | "
            f"{change:+.1f}% | {llvm_counts[0][0]}/{llvm_counts[0][1]} "
            f"-> {llvm_counts[1][0]}/{llvm_counts[1][1]} |",
            flush=True,
        )

    report = {
        "platform": platform.platform(),
        "python": sys.version,
        "rustc": run(["rustc", "--version"]).stdout.decode().strip(),
        "clang": run([clang, "--version"]).stdout.decode(errors="replace").splitlines()[0],
        "runs": args.runs,
        "baseline": {
            "revision": args.baseline_revision,
            "version": run([avocet_bin(baseline), "--version"]).stdout.decode().strip(),
        },
        "candidate": {
            "revision": args.candidate_revision,
            "version": run([avocet_bin(candidate), "--version"]).stdout.decode().strip(),
        },
        "startup_ms": [round(value, 3) for value in startup_ms],
        "cases": results,
    }
    (work / "results.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
