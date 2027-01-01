#!/usr/bin/env python3
"""Compare two extracted release packages' small native builds without parallel load."""

import argparse
import json
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess
import tempfile
import time


def build(cli, source, output, release, env):
    cmd = [str(cli), "build", str(source), "--verbose", "-o", str(output)]
    if release:
        cmd.append("--release")
    result = subprocess.run(cmd, env=env, text=True, encoding="utf-8", capture_output=True)
    if result.returncode:
        raise RuntimeError(f"build failed: {result.stdout}\n{result.stderr}")
    text = result.stdout + "\n" + result.stderr
    def timing(label):
        match = re.search(r"(?m)^\s*" + re.escape(label) + r"\s+([0-9.]+) ms", text)
        return float(match.group(1)) if match else None
    match = re.search(r"\blink\s+([0-9.]+) ms", text)
    if not match:
        raise RuntimeError(f"missing link timing: {text}")
    runtime = re.search(r"(?m)^runtime: (.+)$", text)
    runtime = runtime.group(1).strip() if runtime else None
    if runtime and "(package, shared, no fallback)" not in runtime:
        raise RuntimeError(f"measurement did not use the packaged runtime: {runtime}")
    run = subprocess.run([str(output)], text=True, encoding="utf-8", capture_output=True)
    if run.returncode or run.stdout.strip() != "hello":
        raise RuntimeError(f"unexpected executable result: {run.returncode} {run.stdout} {run.stderr}")
    return {
        "size_bytes": output.stat().st_size,
        "runtime": runtime,
        "link_ms": float(match.group(1)),
        "runtime_search_ms": timing("runtime search"),
        "toolchain_ms": timing("link toolchain"),
        "response_ms": timing("link response"),
        "linker_process_ms": timing("link process"),
        "cleanup_ms": timing("link cleanup"),
    }


def summary(samples):
    values = sorted(sample["link_ms"] for sample in samples)
    return {"min": values[0], "median": statistics.median(values),
            "p90": values[max(0, (len(values) * 9 + 9) // 10 - 1)], "max": values[-1]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path, help="directory with packaged avocet and avocet-runtime")
    parser.add_argument("candidate", type=Path, help="directory with packaged avocet and avocet-runtime")
    parser.add_argument("--iterations", type=int, default=11)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.iterations < 3:
        parser.error("use at least three measured iterations")
    exe = "avocet.exe" if os.name == "nt" else "avocet"
    compilers = {"baseline": args.baseline.resolve() / exe,
                 "candidate": args.candidate.resolve() / exe}
    env = os.environ.copy()
    for key in ("AVOCET_RT_DIR", "CARGO_TARGET_DIR"):
        env.pop(key, None)
    results = {name: {"debug": [], "release": []} for name in compilers}
    with tempfile.TemporaryDirectory(prefix="avocet-link-measure-") as temporary:
        root = Path(temporary)
        source = root / "hello.avo"
        source.write_text('fn main() { println("hello") }\n', encoding="utf-8")
        suffix = ".exe" if os.name == "nt" else ""
        outputs = {name: root / (name + suffix) for name in compilers}
        # Warm each compiler and runtime. Alternate measurement order to reduce drift.
        for name, cli in compilers.items():
            build(cli, source, outputs[name], False, env)
        for iteration in range(args.iterations):
            order = ("baseline", "candidate") if iteration % 2 == 0 else ("candidate", "baseline")
            for name in order:
                results[name]["debug"].append(build(compilers[name], source, outputs[name], False, env))
        for name, cli in compilers.items():
            results[name]["release"].append(build(cli, source, outputs[name], True, env))
    data = {
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "platform": platform.platform(), "machine": platform.machine(),
        "processor": platform.processor(), "iterations": args.iterations,
        "packages": {name: str(path.parent) for name, path in compilers.items()},
        "debug_summary_ms": {name: summary(result["debug"]) for name, result in results.items()},
        "results": results,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(data["debug_summary_ms"], ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
