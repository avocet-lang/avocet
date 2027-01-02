"""Run the checks of GitHub CI on this machine, to find its errors before a push.

    python tools/run-local-tests.py                every check that this machine can run
    python tools/run-local-tests.py clippy tests   only these checks
    python tools/run-local-tests.py --test NAME    only the tests whose name or file contains NAME
    python tools/run-local-tests.py --failed       only the tests that failed last time
    python tools/run-local-tests.py --speed        speed measurements, which CI does not run
    python tools/run-local-tests.py --list         the names of the checks

CI runs every check itself and does not depend on this script's results. The rules are in
docs/quality/testing-strategy.md. Uses only the standard library.
"""

import argparse
import ctypes
import json
import os
import pathlib
import platform
import re
import shutil
import subprocess
import sys
import time
import xml.etree.ElementTree as ElementTree

ROOT = pathlib.Path(__file__).resolve().parent.parent
FAILED = ROOT / "target" / "local-tests-failed.json"
LINUX = platform.system() == "Linux"
# Tests that need these tools fail instead of skipping, as in CI.
REQUIRED = {
    "INSTA_UPDATE": "no",
    "AVOCET_TEST_REQUIRE_LLVM": "1",
    "AVOCET_TEST_REQUIRE_NATIVE": "1",
    "AVOCET_REQUIRE_WASMTIME": "1",
}
SKIP_MARK = "AVOCET_E2E_SKIP:"
SANITIZED = ["-Z", "build-std", "--target", "x86_64-unknown-linux-gnu", "--no-fail-fast"]


def run(command, env=None):
    print(f"\n$ {' '.join(command)}", flush=True)
    try:
        return subprocess.run(command, cwd=ROOT, env={**os.environ, **(env or {})}).returncode
    except OSError as error:
        print(error)
        return 127


def failures(*commands, env=None):
    """Run every command, also after a failure, and return those that failed."""
    return [" ".join(command) for command in commands if run(command, env)]


def vulkan_device():
    """The name of a Vulkan 1.1 GPU that the GPU tests can use, or None.

    This asks the Vulkan loader, not Avocet: a broken Avocet backend must fail the tests, not
    look like a missing device.
    """
    if platform.system() not in ("Windows", "Linux"):
        return None  # Avocet has no Vulkan backend elsewhere.
    pointer, u32 = ctypes.c_void_p, ctypes.c_uint32

    class ApplicationInfo(ctypes.Structure):
        _fields_ = [("type", u32), ("next", pointer), ("app", pointer), ("app_version", u32),
                    ("engine", pointer), ("engine_version", u32), ("api_version", u32)]

    class InstanceCreateInfo(ctypes.Structure):
        _fields_ = [("type", u32), ("next", pointer), ("flags", u32), ("app", pointer),
                    ("layer_count", u32), ("layers", pointer),
                    ("extension_count", u32), ("extensions", pointer)]

    try:
        loader = ctypes.CDLL("vulkan-1.dll" if os.name == "nt" else "libvulkan.so.1")
    except OSError:
        return None
    version_1_1 = 1 << 22 | 1 << 12
    app = ApplicationInfo(type=0, api_version=version_1_1)
    info = InstanceCreateInfo(type=1, app=ctypes.addressof(app))
    instance = pointer()
    if loader.vkCreateInstance(ctypes.byref(info), None, ctypes.byref(instance)):
        return None
    try:
        count = u32()
        if loader.vkEnumeratePhysicalDevices(instance, ctypes.byref(count), None):
            return None
        devices = (pointer * count.value)()
        if loader.vkEnumeratePhysicalDevices(instance, ctypes.byref(count), devices):
            return None
        for device in devices[: count.value]:
            # VkPhysicalDeviceProperties: apiVersion, driverVersion, vendorID, deviceID,
            # deviceType, deviceName[256], then limits. The buffer is larger than the structure.
            properties = (ctypes.c_uint64 * 512)()
            loader.vkGetPhysicalDeviceProperties(pointer(device), properties)
            data = bytes(properties)
            api_version, device_type = int.from_bytes(data[:4], "little"), data[16]
            software = device_type == 4 and os.environ.get("AVOCET_VULKAN_ALLOW_SOFTWARE") != "1"
            if api_version >= version_1_1 and not software:
                return data[20:276].split(b"\0")[0].decode("utf-8", "replace")
        return None
    finally:
        loader.vkDestroyInstance(instance, None)


def test_output(case):
    """The lines a test printed, without the harness's own and without local paths."""
    lines = []
    for tag in ("system-out", "system-err"):
        for line in (case.findtext(tag) or "").splitlines():
            line = line.rstrip()
            if line and not re.match(r"\s*(running \d+ test|test .* \.\.\. |test result: )", line):
                for path, name in ((ROOT, "<repo>"), (pathlib.Path.home(), "<home>")):
                    line = line.replace(str(path), name).replace(path.as_posix(), name)
                lines.append(line)
    return lines


def target_dir():
    return ROOT / os.environ.get("CARGO_TARGET_DIR", "target")


def nextest(profile, *args, env=None):
    """Run nextest and summarize its JUnit file."""
    # nextest writes here even when CARGO_TARGET_DIR moves the build.
    junit = ROOT / "target" / "nextest" / profile / "junit.xml"
    junit.unlink(missing_ok=True)
    status = run(["cargo", "nextest", "run", "--workspace", "--profile", profile, *args], {**REQUIRED, **(env or {})})
    suite = {"passed": 0, "failed": [], "skipped": []}
    cases = []
    if junit.is_file():
        for group in ElementTree.parse(junit).getroot().iter("testsuite"):
            for case in group.iter("testcase"):
                name = f"{group.get('name')} {case.get('name')}"
                output = test_output(case)
                if retries := len(case.findall("flakyFailure")):
                    output.insert(0, f"passed after {retries} failed attempt(s)")
                if case.find("failure") is not None or case.find("error") is not None:
                    suite["failed"].append(name)
                else:
                    suite["passed"] += 1
                if any(SKIP_MARK in line for line in output):
                    suite["skipped"].append(name)
                cases.append({"test": name, "seconds": float(case.get("time", 0)), "output": output})
    # 100 means that tests failed; any other status means that the run itself did not finish.
    if status and (status != 100 or not suite["failed"]):
        suite["failed"].append(f"cargo nextest exited with {status}")
    return suite, cases


def last_failed():
    return json.loads(FAILED.read_text("utf-8")) if FAILED.is_file() else []


def record(failed, ran, every):
    """Remember the failed tests for `--failed`. After a partial run the others keep their state."""
    known = [] if every else last_failed()
    single = [name for name in failed if name in ran]
    FAILED.parent.mkdir(parents=True, exist_ok=True)
    FAILED.write_text(json.dumps(sorted({*(set(known) - ran), *single}), indent=2) + "\n", "utf-8")


def tests(*args):
    if failed := failures(["cargo", "build", "-p", "avocet-cli", "-p", "avocet-rt"]):
        return failed
    vulkan = vulkan_device()
    env = {"AVOCET_TEST_GPU": "vulkan"} if vulkan and "AVOCET_TEST_GPU" not in os.environ else None
    suite, cases = nextest("local", *args, env=env)
    record(suite["failed"], {case["test"] for case in cases}, every=not args)
    print(f"\ntests: {suite['passed']} passed, {len(suite['failed'])} failed, Vulkan {vulkan or 'not found'}")
    for name in suite["skipped"]:
        print(f"  skipped a part for a missing tool: {name}")
    return suite["failed"]


def parity():
    binary = target_dir() / "debug" / ("avocet.exe" if os.name == "nt" else "avocet")
    return failures(["cargo", "build", "-p", "avocet-cli"]) or failures(
        [sys.executable, "tools/proto-py/avocet_proto.py"],
        [sys.executable, "tools/proto-py/compare_regression.py", str(binary)],
        env={"PYTHONUTF8": "1"},
    )


def package():
    return failures(
        [sys.executable, "tools/package-release.py", "--smoke", "--output", str(target_dir() / "package-smoke")]
    )


def examples():
    return failures(["cargo", "build", "--locked", "-p", "avocet-cli", "-p", "avocet-rt"]) or failures(
        [sys.executable, "-B", "tests/verify_freeze_examples.py", str(target_dir() / "debug" / "avocet")],
        env={"AVOCET_VULKAN_ALLOW_SOFTWARE": "1"},
    )


def asan():
    return failures(
        ["cargo", "+nightly", "test", *SANITIZED,
         "-p", "avocet-rt", "-p", "avocet-mir", "-p", "avocet-ffi", "-p", "avocet-hal", "--tests"],
        ["cargo", "+nightly", "test", *SANITIZED, "-p", "avocet-codegen-cranelift", "--lib",
         "--test", "ffi_c_tests", "--test", "ffi_py_tests", "--test", "incremental_10k_bench",
         "--test", "ui_jit_tests"],
        # The incremental check keeps MIR and selection results over many edits (RFC-0015).
        ["cargo", "+nightly", "test", *SANITIZED, "-p", "avocet-mcp", "--lib",
         "--test", "mcp_sibling_modules_tests", "--test", "mcp_self_healing_tests"],
        env={
            "RUSTFLAGS": "-Z sanitizer=address",
            "ASAN_OPTIONS": "detect_leaks=1:strict_string_checks=1:detect_stack_use_after_return=1",
            "LSAN_OPTIONS": f"suppressions={ROOT / '.github' / 'lsan-suppressions.txt'}",
            "AVOCET_TEST_SANITIZER": "address",
            "INSTA_UPDATE": "no",
        },
    )


# Quick checks first. The value says whether this machine can run the check.
CHECKS = {
    "format": (lambda: failures(["cargo", "fmt", "--all", "--", "--check"]), True),
    "docs": (lambda: failures([sys.executable, "tools/check-docs.py"]), True),
    "extension": (lambda: failures(["node", "tools/vscode-avocet/test/mcp-config.test.js"]), True),
    "stdlib": (
        lambda: failures(
            ["cargo", "xtask", "std", "check"], ["cargo", "xtask", "std", "verify-bindings"]
        ),
        True,
    ),
    "clippy": (
        lambda: failures(
            ["cargo", "clippy", "--workspace", "--all-targets", "--all-features", "--", "-D", "warnings"]
        ),
        True,
    ),
    "tests": (tests, True),
    "fuzz": (lambda: failures(["cargo", "test", "-p", "avocet-parser", "--test", "fuzz_proptest", "--release"]), True),
    "parity": (parity, True),
    "package": (package, True),
    "examples": (examples, LINUX and platform.machine() == "x86_64"),
    "asan": (asan, LINUX and platform.machine() == "x86_64"),
}


def speed():
    """Speed tests are the ignored tests; the `speed` profile runs them one at a time."""
    if failed := failures(["cargo", "build", "--release", "-p", "avocet-cli", "-p", "avocet-rt"]):
        return failed
    # Measured programs link the Release runtime, and the C versions need `clang` on the PATH,
    # where the Windows installer does not put it.
    env = {"AVOCET_RT_DIR": str(target_dir() / "release")}
    if os.name == "nt" and not shutil.which("clang"):
        llvm = pathlib.Path(os.environ.get("ProgramFiles", "C:/Program Files"), "LLVM", "bin")
        env["PATH"] = os.pathsep.join([os.environ["PATH"], str(llvm)])
    suite, results = nextest("speed", "--release", "--run-ignored", "only", env=env)
    for result in results:
        print(f"\n[{result['test']}]", *result["output"], sep="\n  ")
    print(f"\nspeed: {suite['passed']} passed, {len(suite['failed'])} failed")
    return suite["failed"]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("checks", nargs="*", metavar="CHECK", help=f"one of: {', '.join(CHECKS)}")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--test", nargs="+", metavar="NAME", help="run the tests whose name or file contains NAME")
    mode.add_argument("--failed", action="store_true", help="run the tests that failed last time")
    mode.add_argument("--speed", action="store_true", help="run and print the speed measurements")
    mode.add_argument("--list", action="store_true", help="print the names of the checks")
    args = parser.parse_args()
    if args.checks and (args.test or args.failed or args.speed or args.list):
        parser.error("name checks or use an option, not both")
    if unknown := [name for name in args.checks if name not in CHECKS]:
        parser.error(f"unknown check: {', '.join(unknown)}; choose from {', '.join(CHECKS)}")
    if args.list:
        for name, (_, available) in CHECKS.items():
            print(name if available else f"{name} (Linux x86_64 only)")
        return 0

    selected = {}
    if args.speed:
        selected["speed"] = speed
    elif args.test:
        if bad := [name for name in args.test if not re.fullmatch(r"[\w:-]+", name)]:
            parser.error(f"not a part of a test name: {', '.join(bad)}")
        # nextest rejects a filter that names no test file.
        files = [file.stem for file in ROOT.glob("*/*/tests/*.rs")]
        terms = [f"test(~{name})" for name in args.test]
        terms += [f"binary(~{name})" for name in args.test if any(name in file for file in files)]
        query = " | ".join(terms)
        selected["tests"] = lambda: tests("-E", query)
    elif args.failed:
        if not (names := last_failed()):
            print("No test failed last time.")
            return 0
        pairs = [name.split(" ", 1) for name in names]
        query = " | ".join(f"(binary_id(={binary}) & test(={test}))" for binary, test in pairs)
        selected["tests"] = lambda: tests("-E", query)
    else:
        for name, (check, available) in CHECKS.items():
            if name in args.checks and not available:
                parser.error(f"{name} runs only on Linux x86_64")
            if name in args.checks or (not args.checks and available):
                selected[name] = check

    results = {}
    for name, check in selected.items():
        started = time.monotonic()
        results[name] = (check(), time.monotonic() - started)
    print("\nSummary")
    for name, (failed, seconds) in results.items():
        print(f"  {'FAIL' if failed else 'ok':4} {name} ({seconds:.0f} s)", *failed, sep="\n         ")
    if not (args.checks or args.test or args.failed or args.speed):
        if missing := [name for name, (_, available) in CHECKS.items() if not available]:
            print(f"  not run on this machine: {', '.join(missing)}")
    return 1 if any(failed for failed, _ in results.values()) else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main())
