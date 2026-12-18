"""Measure checked i64 LLVM IR using Windows MSVC builds."""

import argparse
import hashlib
import os
from pathlib import Path
import re
import statistics
import subprocess
import tempfile
import time


def run(args, **kwargs):
    result = subprocess.run(args, capture_output=True, **kwargs)
    if result.returncode != 0:
        raise RuntimeError(f"{args[0]} exited {result.returncode}: {result.stderr.decode(errors='replace')}")
    return result.stdout


def checked_ir(ir):
    arithmetic = re.compile(r"^  (%v\d+) = (add|sub|mul) i64 (%[\w.]+|-?\d+), (%[\w.]+|-?\d+)$", re.M)
    sites = 0

    def instrument(match):
        nonlocal sites
        result, op, lhs, rhs = match.groups()
        # The emitter uses add with a literal zero for constants and value copies.
        if op == "add" and "0" in (lhs, rhs):
            return match[0]
        sites += 1
        return f"""  %checked{sites} = call {{ i64, i1 }} @llvm.s{op}.with.overflow.i64(i64 {lhs}, i64 {rhs})
  {result} = extractvalue {{ i64, i1 }} %checked{sites}, 0
  %overflow{sites} = extractvalue {{ i64, i1 }} %checked{sites}, 1
  call void @check_overflow(i1 %overflow{sites})"""

    checked = arithmetic.sub(instrument, ir)
    declarations = "\n".join(
        f"declare {{ i64, i1 }} @llvm.s{op}.with.overflow.i64(i64, i64)" for op in ("add", "sub", "mul")
    )
    if "declare void @avocet_aot_trap(" not in ir:
        declarations += "\ndeclare void @avocet_aot_trap(i64) noreturn"
    guard = """define internal void @check_overflow(i1 %overflow) alwaysinline {
entry:
  br i1 %overflow, label %trap, label %ok, !prof !9000
trap:
  call void @avocet_aot_trap(i64 TRAP_CODE)
  unreachable
ok:
  ret void
}
!9000 = !{!"branch_weights", i32 1, i32 2000}
""".replace("TRAP_CODE", str(3021 << 32))
    return f"{checked}\n{declarations}\n{guard}", sites


def link(ir, output, clang, release, linker_args):
    entry = re.search(r"define i64 @(avocet_fn_\d+_main)\(\)", ir)[1]
    llvm_file, obj, shim = (output.with_suffix(suffix) for suffix in (".ll", ".obj", ".rs"))
    llvm_file.write_text(ir, encoding="utf-8")
    shim.write_text(
        f'unsafe extern "C" {{ fn {entry}() -> i64; }}\n'
        f"fn main() {{ avocet_rt::force_link(); std::process::exit(unsafe {{ {entry}() }} as i32); }}\n",
        encoding="utf-8",
    )
    run([clang, "-O3", "-c", llvm_file, "-o", obj])
    run([
        "rustc", "--edition=2024", "--crate-name", "overflow_probe",
        "--extern", f"avocet_rt={release / 'libavocet_rt.rlib'}",
        f"@{linker_args}", "-C", f"link-arg={obj}", "-o", output, shim,
    ])
    return output


def emit_ir(source, output, release, clang):
    ir_path = output.with_suffix(".ll")
    build = run([
        release / "avocet.exe", "build", "--release", "--emit-llvm-ir", ir_path, "-o", output, source,
    ], env=dict(os.environ, AVOCET_RT_DIR=str(release), AVOCET_LLVM_CLANG=str(clang)))
    match = re.search(rb"llvm-fns=(\d+)/(\d+)", build)
    if not match or match[1] != match[2] or match[1] == b"0":
        raise RuntimeError(f"Expected LLVM for every function: {build.decode()}")
    return ir_path.read_text(encoding="utf-8"), int(match[1])


def time_programs(programs, expected):
    times = {name: [] for name in programs}
    for program in programs.values():
        output = run([program])
        if output != expected:
            raise RuntimeError(f"Unexpected output from {program}: {output!r}")
    for trial in range(21):
        order = list(programs) if trial % 2 == 0 else list(reversed(programs))
        for name in order:
            start = time.perf_counter()
            output = run([programs[name]])
            times[name].append(1000 * (time.perf_counter() - start))
            if output != expected:
                raise RuntimeError(f"Unexpected output from {name}: {output!r}")
    return times


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkout", type=Path, help="baseline checkout with a release build of avocet-cli and avocet-rt")
    parser.add_argument("clang", type=Path, help="path to the MSVC clang executable")
    parser.add_argument("--target-dir", type=Path, help="Cargo target directory for checkout (defaults to checkout/target)")
    parser.add_argument("--actual", action="store_true", help="measure the implemented COR-6 lowering without inserting synthetic checks")
    parser.add_argument("--baseline", type=Path, help="v0.1.1 checkout with a release build, for paired measurement with --actual")
    args = parser.parse_args()
    if args.baseline and not args.actual:
        parser.error("--baseline requires --actual")
    checkout, clang = args.checkout.resolve(), args.clang.resolve()
    target = args.target_dir.resolve() if args.target_dir else checkout / "target"
    release = target / "release"
    baseline = args.baseline.resolve() if args.baseline else None
    with tempfile.TemporaryDirectory(prefix="checked-i64-", dir=target) as scratch:
        out = Path(scratch)
        linker_args = out / "rustc.args"
        dependencies = [release / "deps", *release.glob("build/*/*/out")]
        linker_args.write_text("".join(f"-L\ndependency={path}\n" for path in dependencies), encoding="utf-8")

        probe = out / "overflow.avo"
        probe.write_text("fn add(a: i64, b: i64) -> i64 {\n    return a + b\n}\n"
                         "pub fn main() {\n    println(add(9223372036854775807, 1))\n}\n", encoding="utf-8")
        plain, _ = emit_ir(probe, out / "overflow_plain.exe", release, clang)
        if args.actual:
            failure = subprocess.run([out / "overflow_plain.exe"], capture_output=True)
            if failure.returncode != 101 or b"E3021" not in failure.stderr:
                raise RuntimeError(f"Expected E3021 and exit 101: {failure}")
            for name in ("numeric_loop", "parser_scan"):
                source = checkout / "tests/benchmarks/cpu" / f"{name}.avo"
                program = out / f"{name}_cli.exe"
                ir, functions = emit_ir(source, program, release, clang)
                if "@llvm.sadd.with.overflow.i64" not in ir:
                    raise RuntimeError(f"No checked i64 addition in {name}")
                expected = run([program])
                programs = {}
                if baseline:
                    baseline_source = baseline / "tests/benchmarks/cpu" / f"{name}.avo"
                    if baseline_source.read_text(encoding="utf-8") != source.read_text(encoding="utf-8"):
                        raise RuntimeError(f"Benchmark source differs across checkouts: {name}")
                    baseline_ir, baseline_functions = emit_ir(
                        baseline_source, out / f"{name}_baseline_cli.exe", baseline / "target/release", clang
                    )
                    print(f"{name} baseline: LLVM {baseline_functions}/{baseline_functions}")
                    programs["baseline"] = link(
                        baseline_ir, out / f"{name}_baseline.exe", clang, release, linker_args
                    )
                programs["actual"] = link(ir, out / f"{name}_actual.exe", clang, release, linker_args)
                print(f"{name}: LLVM {functions}/{functions}; stdout={expected.decode().strip()}, "
                      f"SHA-256={hashlib.sha256(expected).hexdigest()}")
                for variant, samples in time_programs(programs, expected).items():
                    print(f"{variant}: {statistics.median(samples):.3f} ms [{min(samples):.3f}, {max(samples):.3f}]")
            return
        baseline_output = run([out / "overflow_plain.exe"]).strip()
        if baseline_output != b"-9223372036854775808":
            raise RuntimeError(f"Expected wraparound in the baseline: {baseline_output!r}")
        checked = link(checked_ir(plain)[0], out / "overflow_checked.exe", clang, release, linker_args)
        failure = subprocess.run([checked], capture_output=True)
        if failure.returncode != 101 or b"E3021" not in failure.stderr:
            raise RuntimeError(f"Expected E3021 and exit 101: {failure}")

        for name in ("numeric_loop", "parser_scan"):
            source = checkout / "tests/benchmarks/cpu" / f"{name}.avo"
            baseline = out / f"{name}_cli.exe"
            plain, functions = emit_ir(source, baseline, release, clang)
            checked, sites = checked_ir(plain)
            if sites == 0:
                raise RuntimeError(f"No i64 arithmetic sites instrumented in {name}")
            programs = {
                variant: link(ir, out / f"{name}_{variant}.exe", clang, release, linker_args)
                for variant, ir in (("plain", plain), ("checked", checked))
            }
            expected = run([baseline])
            print(f"{name}: LLVM {functions}/{functions}; {sites} sites; "
                  f"stdout={expected.decode().strip()}, SHA-256={hashlib.sha256(expected).hexdigest()}")
            for variant, samples in time_programs(programs, expected).items():
                print(f"{variant}: {statistics.median(samples):.3f} ms [{min(samples):.3f}, {max(samples):.3f}]")


if __name__ == "__main__":
    main()
