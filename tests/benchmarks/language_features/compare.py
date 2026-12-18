"""Compare Avocet Release programs with Rust on language features the CPU suite does not cover.

Usage: python compare.py <avocet executable> <avocet-rt directory>

Each `.avo`/`.rs` pair runs the same algorithm. `SIZE` is replaced before compiling. Two sizes
per case show whether the time grows linearly.
"""

import os
import pathlib
import statistics
import subprocess
import sys
import tempfile
import time

HERE = pathlib.Path(__file__).resolve().parent
SIZES = {
    "list_map_filter_fold": (1_000_000, 10_000_000),
    "map_int_insert_lookup": (100_000, 1_000_000),
    "map_str_insert_lookup": (50_000, 500_000),
    "nested_list_matmul": (150, 300),
    "record_sort": (50_000, 500_000),
    "result_propagation": (1_000_000, 10_000_000),
    "string_append": (50_000, 200_000),
    "string_chars": (1_000_000, 10_000_000),
    "string_join_split": (100_000, 1_000_000),
}
EMPTY = {"avo": "fn main() {\n    println(0)\n}\n", "rs": "fn main() {\n    println!(\"0\");\n}\n"}
RUNS = 11


def build(avocet, work, name, text, extension):
    source = work / f"{name}.{extension}"
    program = work / f"{name}_{extension}.exe"
    source.write_text(text, encoding="utf-8")
    if extension == "avo":
        command = [avocet, "build", "--release", source, "-o", program]
    else:
        command = ["rustc", "-Copt-level=3", source, "-o", program]
    result = subprocess.run(command, cwd=work, capture_output=True, text=True, encoding="utf-8")
    if result.returncode:
        raise RuntimeError(f"{name}.{extension}:\n{result.stdout}{result.stderr}")
    return program, "Cranelift" in result.stdout + result.stderr


def measure(programs):
    """Return the median time (ms) and the output of each program, alternating the runs."""
    outputs = [subprocess.run([p], check=True, capture_output=True).stdout.split() for p in programs]
    times = [[] for _ in programs]
    for _ in range(RUNS):
        for program, samples in zip(programs, times):
            start = time.perf_counter()
            subprocess.run([program], check=True, capture_output=True)
            samples.append((time.perf_counter() - start) * 1000)
    return [statistics.median(samples) for samples in times], outputs


def main():
    avocet = pathlib.Path(sys.argv[1]).resolve()
    os.environ["AVOCET_RT_DIR"] = str(pathlib.Path(sys.argv[2]).resolve())
    with tempfile.TemporaryDirectory() as directory:
        work = pathlib.Path(directory)
        programs = [build(avocet, work, "empty", EMPTY[e], e)[0] for e in ("avo", "rs")]
        startup, _ = measure(programs)
        print(f"startup: avocet {startup[0]:.1f} ms, rust {startup[1]:.1f} ms")
        print("| case | size | Avocet ms | Rust ms | ratio | backend |")
        print("| --- | ---: | ---: | ---: | ---: | --- |")
        for name, sizes in SIZES.items():
            for size in sizes:
                built = [
                    build(avocet, work, f"{name}_{size}", (HERE / f"{name}.{e}").read_text("utf-8").replace("SIZE", str(size)), e)
                    for e in ("avo", "rs")
                ]
                times, outputs = measure([program for program, _ in built])
                if outputs[0] != outputs[1]:
                    raise RuntimeError(f"{name}: outputs differ: {outputs}")
                net = [max(t - s, 0.1) for t, s in zip(times, startup)]
                backend = "mixed" if built[0][1] else "LLVM"
                print(f"| `{name}` | {size:,} | {net[0]:.1f} | {net[1]:.1f} | {net[0] / net[1]:.1f}x | {backend} |", flush=True)


if __name__ == "__main__":
    main()
