"""Measure string_append in-process so startup time does not dominate the Rust samples."""

import argparse
import json
import os
from pathlib import Path
import statistics

from measure_baseline import HERE, build, measure, run
from profile_baseline import CLOCK_HELPERS


SIZES = (50_000, 100_000, 200_000, 400_000)
REPEATS = 100
RUNS = 15


def source(extension, size):
    text = (HERE / f"string_append.{extension}").read_text(encoding="utf-8")
    kernel, marker, _ = text.partition("fn main()")
    if not marker:
        raise ValueError(f"Missing main in string_append.{extension}")
    if extension == "avo":
        return CLOCK_HELPERS + kernel + f"""fn main() {{
    let start = profile_start()
    let mut sum = 0
    let mut i = 0
    while i < {REPEATS} {{
        sum += run({size})
        i += 1
    }}
    println(profile_elapsed(start))
    println(sum)
}}
"""
    return kernel + f"""fn main() {{
    let start = std::time::Instant::now();
    let mut sum = 0;
    for _ in 0..{REPEATS} {{
        sum += run(std::hint::black_box({size}));
    }}
    println!("{{}}", start.elapsed().as_nanos());
    println!("{{sum}}");
}}
"""


def measure_kernel(programs, size):
    def sample(program):
        nanos, checksum = map(int, run([program], cwd=program.parent).stdout.splitlines())
        if checksum != size * 2 * REPEATS:
            raise RuntimeError(f"Unexpected checksum {checksum} from {program}")
        return nanos / 1_000_000 / REPEATS

    for program in programs.values():
        sample(program)
    samples = {extension: [] for extension in programs}
    order = list(programs)
    for trial in range(RUNS):
        for extension in order if trial % 2 == 0 else reversed(order):
            samples[extension].append(sample(programs[extension]))
    return samples


def compare_process_times(work, release, baseline, clang):
    report = {}
    for size in (50_000, 200_000):
        name = f"string_append_process_{size}"
        text = (HERE / "string_append.avo").read_text(encoding="utf-8").replace("SIZE", str(size))
        os.environ["AVOCET_RT_DIR"] = str(baseline)
        old, baseline_llvm = build(work, baseline, clang, f"{name}_baseline", "avo", text)
        os.environ["AVOCET_RT_DIR"] = str(release)
        new, candidate_llvm = build(work, release, clang, name, "avo", text)
        if any(compiled != total for compiled, total in (baseline_llvm, candidate_llvm)):
            raise RuntimeError("The untimed fixture must compile entirely with LLVM")
        result = measure({"avo": new, "baseline": old}, RUNS)
        result.update(baseline_llvm=baseline_llvm, candidate_llvm=candidate_llvm)
        report[size] = result
        medians = {variant: statistics.median(samples) for variant, samples in result["samples_ms"].items()}
        print(f"{size} including startup: {medians['baseline']:.3f} ms baseline, "
              f"{medians['avo']:.3f} ms candidate", flush=True)
    (work / "append-process-samples.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path)
    parser.add_argument("clang", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--baseline-release", type=Path, help="compare the untimed fixture with the previous release")
    args = parser.parse_args()
    release, clang, work = (path.resolve() for path in (args.release, args.clang, args.output))
    work.mkdir(parents=True, exist_ok=False)
    os.environ.update(AVOCET_RT_DIR=str(release), AVOCET_LLVM_CLANG=str(clang))

    programs = {}
    for size in SIZES:
        name = f"string_append_{size}"
        avocet, llvm = build(work, release, clang, name, "avo", source("avo", size))
        ir = (work / f"{name}.ll").read_text(encoding="utf-8")
        if llvm[1] - llvm[0] != 2 or "call ptr @avocet_str_append_owned(" not in ir:
            raise RuntimeError("LLVM must compile the owned append kernel and the loop that times it")
        rust, _ = build(work, release, clang, name, "rs", source("rs", size))
        programs[size] = {"avo": avocet, "rs": rust}, llvm

    report = {}
    for size, (pair, llvm) in programs.items():
        samples = measure_kernel(pair, size)
        report[size] = {"llvm_functions": llvm, "samples_ms": samples}
        medians = {extension: statistics.median(values) for extension, values in samples.items()}
        ratio = medians["avo"] / medians["rs"]
        print(f"{size}: {medians['avo']:.3f} ms Avocet, {medians['rs']:.3f} ms Rust; {ratio:.2f}x", flush=True)
    (work / "append-samples.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    if args.baseline_release:
        compare_process_times(work, release, args.baseline_release.resolve(), clang)


if __name__ == "__main__":
    main()
