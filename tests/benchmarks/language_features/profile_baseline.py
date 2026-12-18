"""Measure sort phases and string runtime allocations in the Windows Avocet baseline."""

import argparse
import json
import os
from pathlib import Path
import statistics

from measure_baseline import HERE, SIZES, build, run


CLOCK_HELPERS = """use std.time

fn profile_start() -> time.Instant {
    return time.now()
}

fn profile_elapsed(start: time.Instant) -> i64 {
    return start.elapsed().as_nanos()
}

"""


def insert_before(source, marker, code):
    if source.count(marker) != 1:
        raise ValueError(f"Expected one instrumentation point: {marker!r}")
    return source.replace(marker, code + marker, 1)


def profile(work, release, clang, name, source, points, runs):
    plain, plain_llvm = build(work, release, clang, f"{name}_plain", "avo", source)
    expected = run([plain], cwd=work).stdout.strip()
    # Keep the unsupported clock operations in separate functions so the measured code can use LLVM.
    source = CLOCK_HELPERS + source
    for marker, code in points:
        source = insert_before(source, marker, code)
    program, profile_llvm = build(work, release, clang, name, "avo", source)

    def sample():
        preparation, sorting, checksum = run([program], cwd=work).stdout.splitlines()
        if checksum != expected:
            raise RuntimeError(f"Instrumentation changed the checksum of {name}")
        return int(preparation) / 1_000_000, int(sorting) / 1_000_000

    sample()
    samples = [sample() for _ in range(runs)]
    prep_ms, sort_ms = map(list, zip(*samples))
    print(f"{name}: prep={statistics.median(prep_ms):.3f} ms; sort={statistics.median(sort_ms):.3f} ms; "
          f"LLVM {plain_llvm} -> {profile_llvm}")
    return {"prep_ms": prep_ms, "sort_ms": sort_ms, "plain_llvm": plain_llvm,
            "profile_llvm": profile_llvm, "stdout": expected.decode()}


def measure_allocations(work, release):
    program = work / "string_runtime_allocs.exe"
    compiler_args = work / "runtime-dependencies.args"
    # Cargo can store dependencies in `deps` or in per-crate build directories.
    dependency_dirs = set(release.glob("build/*/*/out"))
    if (release / "deps").is_dir():
        dependency_dirs.add(release / "deps")
    compiler_args.write_text("".join(f"-L\ndependency={path}\n" for path in sorted(dependency_dirs)),
                             encoding="utf-8")
    run(["rustc", "--edition=2024", "-O", "--extern", f"avocet_rt={release / 'libavocet_rt.rlib'}",
         f"@{compiler_args}", HERE / "string_runtime_allocs.rs", "-o", program], cwd=work)
    output = run([program], cwd=work).stdout.decode()
    (work / "string-allocations.txt").write_text(output, encoding="utf-8")
    print(output, end="")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path)
    parser.add_argument("clang", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--runs", type=int, default=15)
    args = parser.parse_args()
    if args.runs < 3:
        parser.error("--runs must be at least 3")
    release, clang, work = (path.resolve() for path in (args.release, args.clang, args.output))
    work.mkdir(parents=True, exist_ok=False)
    os.environ.update(AVOCET_RT_DIR=str(release), AVOCET_LLVM_CLANG=str(clang))

    start = "    let prep_start = profile_start()\n"
    sort_start = "    let prep_ns = profile_elapsed(prep_start)\n    let sort_start = profile_start()\n"
    sort_end = "    let sort_ns = profile_elapsed(sort_start)\n    println(prep_ns)\n    println(sort_ns)\n"
    cpu = (HERE.parent / "cpu" / "sort_bench.avo").read_text(encoding="utf-8")
    cpu_points = (("    let mut xs: [i64] = []", start), ("    heapsort(xs, n)\n", sort_start),
                  ("    let checksum =", sort_end))
    report = {"sort_bench": profile(work, release, clang, "sort_bench", cpu, cpu_points, args.runs)}
    record = (HERE / "record_sort.avo").read_text(encoding="utf-8")
    points = (("    let mut xs: [P] = []", start), ("    let ys = xs.sort_by", sort_start),
              ("    return ys[0].x", sort_end))
    for size in SIZES["record_sort"]:
        name = f"record_sort_{size}"
        source = record.replace("SIZE", str(size))
        report[name] = profile(work, release, clang, name, source, points, args.runs)
    (work / "phases.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    measure_allocations(work, release)


if __name__ == "__main__":
    main()
