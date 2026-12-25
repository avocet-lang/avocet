"""Record Windows Release CPU and language-feature benchmark samples and LLVM evidence."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess
import time

from compare import EMPTY, HERE, SIZES


CPU_CASES = ("numeric_loop", "parser_scan", "sort_bench", "tree_update")
LLVM_FUNCTIONS = re.compile(r"\bllvm-fns=(\d+)/(\d+)\b")


def run(command, **kwargs):
    result = subprocess.run(command, capture_output=True, **kwargs)
    if result.returncode:
        details = (result.stdout + result.stderr).decode(errors="replace")
        raise RuntimeError(f"{command} exited {result.returncode}:\n{details}")
    return result


def avocet_bin(release):
    for name in ("avocet.exe", "avocet") if os.name == "nt" else ("avocet", "avocet.exe"):
        candidate = release / name
        if candidate.is_file():
            return candidate
    raise FileNotFoundError(f"no avocet executable in {release}")


def build(work, release, clang, name, extension, source):
    source_path = work / f"{name}.{extension}"
    source_path.write_text(source, encoding="utf-8")
    suffix = ".exe" if os.name == "nt" else ""
    program = work / f"{name}_{extension}{suffix}"
    if extension == "avo":
        command = [avocet_bin(release), "build", "--release", "--emit-llvm-ir",
                   work / f"{name}.ll", "-o", program, source_path]
    elif extension == "rs":
        command = ["rustc", "-Copt-level=3", source_path, "-o", program]
    else:
        command = [clang, "-O3", source_path, "-o", program]

    result = run(command, cwd=work)
    log = "\n".join(part.decode(errors="replace").strip() for part in (result.stdout, result.stderr))
    (work / f"{name}_{extension}.build.log").write_text(log, encoding="utf-8")
    if extension == "avo":
        count = LLVM_FUNCTIONS.search(log)
        if count is None or int(count[1]) == 0:
            raise RuntimeError(f"LLVM Release did not compile any functions in {name}:\n{log}")
        return program, [int(count[1]), int(count[2])]
    return program, None


def measure(programs, runs):
    samples = {extension: [] for extension in programs}

    # Use a common newline convention for Windows CRT and native stdout.
    def output(program):
        return run([program], cwd=program.parent).stdout.replace(b"\r\n", b"\n")

    expected = output(programs["avo"])
    for extension, program in programs.items():
        if extension != "avo" and output(program) != expected:
            raise RuntimeError(f"Warm-up output differed for {extension}: {program}")
    order = list(programs)
    for trial in range(runs):
        for extension in order[trial % len(order):] + order[:trial % len(order)]:
            start = time.perf_counter_ns()
            actual = output(programs[extension])
            samples[extension].append((time.perf_counter_ns() - start) / 1_000_000)
            if actual != expected:
                raise RuntimeError(f"Output differed on sample {trial + 1}: {programs[extension]}")
    return {
        "stdout": expected.decode(),
        "sha256": hashlib.sha256(expected).hexdigest(),
        "samples_ms": samples,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path, help="directory with avocet.exe and the matching Release runtime")
    parser.add_argument("clang", type=Path, help="path to the Windows MSVC clang executable")
    parser.add_argument("output", type=Path, help="directory for emitted IR, build logs and samples.json")
    parser.add_argument("--runs", type=int, default=15)
    parser.add_argument("--case", action="append", help="measure only this fixture (repeatable)")
    args = parser.parse_args()
    if args.runs < 3:
        parser.error("--runs must be at least 3")
    release, clang, work = (path.resolve() for path in (args.release, args.clang, args.output))
    work.mkdir(parents=True, exist_ok=False)
    os.environ.update(AVOCET_RT_DIR=str(release), AVOCET_LLVM_CLANG=str(clang))

    fixtures = {"empty": dict(EMPTY, c="#include <stdio.h>\nint main(void) { puts(\"0\"); }\n")}
    for name in CPU_CASES:
        fixtures[name] = {ext: (HERE.parent / "cpu" / f"{name}.{ext}").read_text(encoding="utf-8")
                          for ext in ("avo", "rs", "c")}
    for name, sizes in SIZES.items():
        sources = {ext: (HERE / f"{name}.{ext}").read_text(encoding="utf-8") for ext in ("avo", "rs")}
        for size in sizes:
            fixtures[f"{name}_{size}"] = {ext: source.replace("SIZE", str(size)) for ext, source in sources.items()}

    if args.case:
        unknown = set(args.case) - fixtures.keys()
        if unknown:
            parser.error(f"unknown case(s): {', '.join(sorted(unknown))}")
        fixtures = {"empty": fixtures["empty"], **{name: fixtures[name] for name in args.case}}

    builds = {}
    for name, sources in fixtures.items():
        avocet, llvm = build(work, release, clang, name, "avo", sources["avo"])
        programs = {"avo": avocet}
        for extension, source in sources.items():
            if extension != "avo":
                programs[extension], _ = build(work, release, clang, name, extension, source)
        builds[name] = programs, llvm

    report = {
        "platform": platform.platform(),
        "revision": run(["git", "rev-parse", "HEAD"], cwd=HERE).stdout.decode().strip(),
        "avocet": run([avocet_bin(release), "--version"]).stdout.decode().strip(),
        "rustc": run(["rustc", "--version"]).stdout.decode().strip(),
        "clang": run([clang, "--version"]).stdout.decode().splitlines()[0],
        "runs": args.runs,
        "cases": {},
    }
    for name, (programs, llvm) in builds.items():
        result = measure(programs, args.runs)
        result["llvm_functions"] = llvm
        report["cases"][name] = result
        medians = {ext: round(statistics.median(values), 3) for ext, values in result["samples_ms"].items()}
        print(f"{name}: LLVM {llvm[0]}/{llvm[1]}; {medians}", flush=True)
    (work / "samples.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
