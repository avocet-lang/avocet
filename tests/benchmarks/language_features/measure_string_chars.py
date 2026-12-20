"""Compare streamed string_chars with Rust using in-process timings."""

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
    source = (HERE / f"string_chars.{extension}").read_text(encoding="utf-8")
    kernel, marker, _ = source.partition("fn main()")
    if not marker:
        raise ValueError(f"Missing main in string_chars.{extension}")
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


def measure(pair, size):
    expected = f"{size // 8 * REPEATS}\n".encode()

    def sample(program):
        nanos, checksum = run([program], cwd=program.parent).stdout.splitlines()
        if checksum + b"\n" != expected:
            raise RuntimeError(f"Unexpected checksum {checksum!r} from {program}")
        return int(nanos) / 1_000_000 / REPEATS

    for program in pair.values():
        sample(program)
    samples = {name: [] for name in pair}
    order = list(pair)
    for trial in range(RUNS):
        for name in order if trial % 2 == 0 else reversed(order):
            samples[name].append(sample(pair[name]))
    return {"samples_ms": samples, "checksum": int(expected), "sha256": hashlib.sha256(expected).hexdigest()}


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
    for size in SIZES["string_chars"]:
        name = f"string_chars_{size}"
        avocet, llvm = build(work, release, clang, name, "avo", timed_source("avo", size))
        ir = (work / f"{name}.ll").read_text(encoding="utf-8")
        if llvm != [2, 4] or "utf8_byte" not in ir or "@avocet_str_chars" in ir or "@avocet_str_utf8_char" in ir:
            raise RuntimeError("LLVM must compile the measured loop without list or character materialization")
        rust, _ = build(work, release, clang, name, "rs", timed_source("rs", size))
        programs[size] = ({"avo": avocet, "rs": rust}, llvm)

    report = {}
    for size, (pair, llvm) in programs.items():
        result = measure(pair, size)
        result["llvm_functions"] = llvm
        report[size] = result
        medians = {name: statistics.median(values) for name, values in result["samples_ms"].items()}
        ratio = medians["avo"] / medians["rs"]
        print(f"{size}: {medians['avo']:.3f} ms Avocet, {medians['rs']:.3f} ms Rust; {ratio:.2f}x", flush=True)
    (work / "chars-samples.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
