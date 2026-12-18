"""Time nested_list_matmul with LLVM Release and Rust inside each process."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics

from measure_baseline import HERE, SIZES, build, run
from profile_baseline import CLOCK_HELPERS


REPEATS = 10
RUNS = 15


def timed_source(extension, size):
    fixture = (HERE / f"nested_list_matmul.{extension}").read_text(encoding="utf-8")
    kernel, marker, _ = fixture.partition("fn main()")
    if not marker:
        raise ValueError(f"Missing main in nested_list_matmul.{extension}")
    if extension == "avo":
        return CLOCK_HELPERS + kernel + f"""fn main() {{
    let start = profile_start()
    let mut total: f64 = 0.0
    let mut i = 0
    while i < {REPEATS} {{
        total += run({size})
        i += 1
    }}
    println(profile_elapsed(start))
    println(total)
}}
"""
    return kernel + f"""fn main() {{
    let start = std::time::Instant::now();
    let mut total = 0.0;
    for _ in 0..{REPEATS} {{
        total += run(std::hint::black_box({size}));
    }}
    println!("{{}}", start.elapsed().as_nanos());
    println!("{{total}}");
}}
"""


def measure(pair):
    def read(program):
        nanos, output = run([program], cwd=program.parent).stdout.splitlines()
        return int(nanos) / 1_000_000 / REPEATS, output

    _, expected = read(pair["rs"])
    if read(pair["avo"])[1] != expected:
        raise RuntimeError("Warm-up checksums differ")
    samples = {name: [] for name in pair}
    order = list(pair)
    for trial in range(RUNS):
        for name in order if trial % 2 == 0 else reversed(order):
            elapsed, output = read(pair[name])
            if output != expected:
                raise RuntimeError(f"Unexpected checksum {output!r} from {pair[name]}")
            samples[name].append(elapsed)
    return {
        "samples_ms": samples,
        "checksum": expected.decode(),
        "sha256": hashlib.sha256(expected + b"\n").hexdigest(),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path)
    parser.add_argument("clang", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    release, clang, work = (path.resolve() for path in (args.release, args.clang, args.output))
    work.mkdir(parents=True, exist_ok=False)
    os.environ.update(AVOCET_RT_DIR=str(release), AVOCET_LLVM_CLANG=str(clang))

    programs = {}
    for size in SIZES["nested_list_matmul"]:
        name = f"nested_list_matmul_{size}"
        avocet, llvm = build(work, release, clang, name, "avo", timed_source("avo", size))
        ir_path = work / f"{name}.ll"
        optimized = work / f"{name}.optimized.ll"
        run([clang, "-O3", "-S", "-emit-llvm", ir_path, "-o", optimized])
        ir = optimized.read_text(encoding="utf-8")
        if llvm != [2, 4] or "@avocet_list_get" in ir or "load double" not in ir:
            raise RuntimeError("Expected native LLVM matrix multiplication with inline list reads")
        rust, _ = build(work, release, clang, name, "rs", timed_source("rs", size))
        programs[size] = ({"avo": avocet, "rs": rust}, llvm)

    report = {}
    for size, (pair, llvm) in programs.items():
        result = measure(pair)
        result["llvm_functions"] = llvm
        report[size] = result
        medians = {name: statistics.median(values) for name, values in result["samples_ms"].items()}
        ratio = medians["avo"] / medians["rs"]
        print(f"{size}: {medians['avo']:.3f} ms Avocet, {medians['rs']:.3f} ms Rust; {ratio:.2f}x", flush=True)
    (work / "nested-list-samples.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
