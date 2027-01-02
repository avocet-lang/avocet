"""Compares two compilers on programs that call linked functions of the standard library.

    python measure.py <baseline-dir> <candidate-dir> <clang> <output.json> [--runs 11] [--build-runs 7]

Each directory holds an `avocet` executable and the Release runtime built with it
(`cargo build --release -p avocet-cli -p avocet-rt`). Every program here is built with
Cranelift (Debug) and LLVM (Release) before the first timed run, and has to print the same with
both compilers. Runs alternate between the compilers, one program at a time. The result has the
time, the peak memory and the size of each program, and the time of `check`, of a first build
and of a rebuild after an edit of a package that contains all of them.
"""

import argparse
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "value_equality"))
from measure_equality import avocet, build_native, run_timed_with_rss  # noqa: E402

SIDES = ("baseline", "candidate")


def change(samples):
    """Medians, ranges, and the change of the median in percent."""
    result = {
        side: {"median": statistics.median(samples[side]), "min": min(samples[side]), "max": max(samples[side])}
        for side in SIDES
    }
    result["change_percent"] = round(
        (result["candidate"]["median"] / result["baseline"]["median"] - 1) * 100, 2
    )
    # The pairs ran next to each other, so their ratio leaves out slow changes of the machine.
    ratios = [c / b for b, c in zip(samples["baseline"], samples["candidate"])]
    result["paired_change_percent"] = round((statistics.median(ratios) - 1) * 100, 2)
    return result


def alternate(index):
    return SIDES if index % 2 == 0 else SIDES[::-1]


def measure_programs(directories, work, clang, runs):
    programs = {}
    for fixture in sorted(HERE.glob("*.avo")):
        for mode in ("release", "debug"):
            entry = {}
            for side in SIDES:
                executable, backend, _ = build_native(directories[side], work / side, fixture, mode, clang)
                if executable is None:
                    raise RuntimeError(f"{fixture.name} {mode} {side}: {backend}")
                entry[side] = (executable, backend)
            programs[f"{fixture.stem}/{mode}"] = entry
    results = {}
    os.chdir(work)
    for name, entry in programs.items():
        outputs = {side: run_timed_with_rss([str(entry[side][0])])[0] for side in SIDES}
        if outputs["baseline"] != outputs["candidate"]:
            raise RuntimeError(f"{name} prints different results: {outputs}")
        times, memory = ({side: [] for side in SIDES} for _ in range(2))
        for index in range(runs):
            for side in alternate(index):
                _, elapsed, peak = run_timed_with_rss([str(entry[side][0])])
                times[side].append(elapsed)
                memory[side].append(peak)
        sizes = {side: entry[side][0].stat().st_size for side in SIDES}
        results[name] = {
            "backend": {side: entry[side][1] for side in SIDES},
            "output": outputs["baseline"].decode().strip(),
            "time_ms": change(times),
            "peak_memory_kib": change(memory),
            "size_bytes": sizes | {
                "change_percent": round((sizes["candidate"] / sizes["baseline"] - 1) * 100, 2)
            },
        }
    return results


def write_package(directory):
    """A package with one module for each program. Returns the module that the rebuild edits."""
    source = directory / "src"
    source.mkdir(parents=True)
    (directory / "Avocet.toml").write_text('[package]\nname = "programs"\nversion = "0.1.0"\n')
    names = [fixture.stem for fixture in sorted(HERE.glob("*.avo"))]
    for name in names:
        text = (HERE / f"{name}.avo").read_text(encoding="utf-8")
        (source / f"{name}.avo").write_text(
            text.replace("pub fn main()", "pub fn run()"), encoding="utf-8"
        )
    uses = "".join(f"use {name}\n" for name in names)
    calls = "".join(f"    {name}.run()\n" for name in names)
    (source / "main.avo").write_text(f"{uses}\npub fn main() {{\n{calls}}}\n")
    return source / "url_parse.avo"


def timed(command, directory, compiler, clang):
    env = os.environ | {"AVOCET_RT_DIR": str(compiler), "AVOCET_LLVM_CLANG": str(clang)}
    start = time.perf_counter_ns()
    result = subprocess.run(command, cwd=directory, env=env, capture_output=True)
    elapsed = (time.perf_counter_ns() - start) / 1_000_000
    if result.returncode:
        raise RuntimeError(f"{command}: {(result.stdout + result.stderr).decode(errors='replace')}")
    return elapsed


def measure_builds(directories, work, clang, runs):
    results = {}
    packages = {side: work / f"package-{side}" for side in SIDES}
    edited = {side: write_package(packages[side]) for side in SIDES}
    check = {side: [] for side in SIDES}
    for index in range(runs + 1):
        for side in alternate(index):
            elapsed = timed(
                [str(avocet(directories[side])), "check", "src/main.avo"],
                packages[side], directories[side], clang,
            )
            if index:
                check[side].append(elapsed)
    results["check"] = change(check)
    for mode, option in (("release", ["--release"]), ("debug", [])):
        first, rebuild = ({side: [] for side in SIDES} for _ in range(2))
        for index in range(runs + 1):
            for side in alternate(index):
                package, command = packages[side], [str(avocet(directories[side])), "build", *option]
                shutil.rmtree(package / "target", ignore_errors=True)
                cold = timed(command, package, directories[side], clang)
                text = edited[side].read_text(encoding="utf-8")
                edited[side].write_text(text.replace("total += ", "total += 1 + ", 1), encoding="utf-8")
                warm = timed(command, package, directories[side], clang)
                edited[side].write_text(text, encoding="utf-8")
                if index:
                    first[side].append(cold)
                    rebuild[side].append(warm)
        results[f"first_build/{mode}"] = change(first)
        results[f"rebuild/{mode}"] = change(rebuild)
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawTextHelpFormatter)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("clang", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--runs", type=int, default=11)
    parser.add_argument("--build-runs", type=int, default=7)
    args = parser.parse_args()
    directories = {"baseline": args.baseline.resolve(), "candidate": args.candidate.resolve()}
    output = args.output.resolve()
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as temporary:
        work = Path(temporary)
        builds = measure_builds(directories, work, args.clang, args.build_runs)
        programs = measure_programs(directories, work, args.clang, args.runs)
        os.chdir(HERE)
    report = {
        "platform": platform.platform(),
        "processor": platform.processor(),
        "runs": args.runs,
        "build_runs": args.build_runs,
        "builds": builds,
        "programs": programs,
    }
    output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    for name, entry in builds.items():
        print(f"{name:24} {entry['baseline']['median']:9.1f} ms {entry['change_percent']:+6.1f}% paired {entry['paired_change_percent']:+6.1f}%")
    for name, entry in programs.items():
        t, m = entry["time_ms"], entry["peak_memory_kib"]
        print(f"{name:24} {t['baseline']['median']:9.1f} ms {t['change_percent']:+6.1f}% paired {t['paired_change_percent']:+6.1f}%"
              f"  rss {m['change_percent']:+5.1f}%  size {entry['size_bytes']['change_percent']:+5.1f}%")


if __name__ == "__main__":
    main()
