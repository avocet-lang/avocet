"""Run the tests that GitHub CI leaves to developers and record the result.

    python tools/run-local-tests.py            every test and speed measurement, writes the report
    python tools/run-local-tests.py --rerun    failed tests of the report only, updates it
    python tools/run-local-tests.py --speed    speed measurements only, prints them
    python tools/run-local-tests.py --verify   check the committed report (CI runs this)

The rules are in docs/quality/testing-strategy.md. Uses only the standard library.
"""

import argparse
import ctypes
import datetime
import hashlib
import json
import os
import pathlib
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ElementTree

ROOT = pathlib.Path(__file__).resolve().parent.parent
REPORTS = ROOT / "docs" / "reports" / "local-tests"
JSON_REPORT = REPORTS / "latest.json"
MARKDOWN_REPORT = REPORTS / "latest.md"
SCHEMA = 1
SUITES = ("functional", "prototype-parity", "speed")
# Tests that need these tools fail instead of skipping: CI relies on this run for them.
REQUIRED = {
    "INSTA_UPDATE": "no",
    "AVOCET_TEST_REQUIRE_LLVM": "1",
    "AVOCET_REQUIRE_WASMTIME": "1",
}
SKIP_MARK = "AVOCET_E2E_SKIP:"


def git(*args, env=None):
    return subprocess.run(
        ["git", *args], cwd=ROOT, env=env, check=True, capture_output=True
    ).stdout.decode("utf-8")


def affects_tests(path):
    """Documents other than the embedded specification and CI definitions do not."""
    if path.startswith("docs/"):
        return path.startswith("docs/spec/")
    return not path.startswith(".github/") and not re.fullmatch(r"[^/]+\.md", path)


def fingerprint():
    """Hash the paths and contents, as Git would commit them, of the files that affect tests.

    A temporary index covers uncommitted changes and leaves the real one alone.
    """
    with tempfile.TemporaryDirectory() as folder:
        env = {**os.environ, "GIT_INDEX_FILE": str(pathlib.Path(folder) / "index")}
        git("read-tree", "HEAD", env=env)
        git("add", "--all", env=env)
        entries = git("ls-files", "--stage", "-z", env=env).split("\0")
    digest = hashlib.sha256()
    for entry in sorted(filter(None, entries), key=lambda entry: entry.partition("\t")[2]):
        info, _, path = entry.partition("\t")
        if affects_tests(path):
            digest.update(f"{info.split()[1]} {path}\n".encode())
    return digest.hexdigest()


def run(command, env=None):
    print(f"\n$ {' '.join(command)}", flush=True)
    return subprocess.run(command, cwd=ROOT, env={**os.environ, **(env or {})}).returncode


def version(*command):
    try:
        out = subprocess.run(command, capture_output=True, text=True).stdout
    except OSError:
        return "not found"
    return out.splitlines()[0].strip() if out.strip() else "not found"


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
    started = time.monotonic()
    status = run(["cargo", "nextest", "run", "--workspace", "--profile", profile, *args], {**REQUIRED, **(env or {})})
    suite = {"seconds": round(time.monotonic() - started, 1), "passed": 0, "failed": [], "skipped": []}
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


def functional(vulkan, *args):
    if run(["cargo", "build", "-p", "avocet-cli", "-p", "avocet-rt"]):
        return {"seconds": 0, "passed": 0, "failed": ["build"], "skipped": []}
    env = {"AVOCET_TEST_GPU": "vulkan"} if vulkan and "AVOCET_TEST_GPU" not in os.environ else None
    suite, cases = nextest("local", *args, env=env)
    slowest = sorted(cases, key=lambda case: -case["seconds"])[:20]
    suite["slowest"] = [{"test": case["test"], "seconds": case["seconds"]} for case in slowest]
    return suite


def prototype_parity():
    binary = target_dir() / "debug" / ("avocet.exe" if os.name == "nt" else "avocet")
    started = time.monotonic()
    utf8 = {"PYTHONUTF8": "1"}
    failed = [
        script
        for script, *args in (["avocet_proto.py"], ["compare_regression.py", str(binary)])
        if run([sys.executable, f"tools/proto-py/{script}", *args], utf8)
    ]
    return {
        "seconds": round(time.monotonic() - started, 1),
        "passed": 2 - len(failed),
        "failed": failed,
        "skipped": [],
    }


def speed(*args):
    """Speed tests are the ignored tests; the `speed` profile runs them one at a time."""
    if run(["cargo", "build", "--release", "-p", "avocet-cli", "-p", "avocet-rt"]):
        return {"seconds": 0, "passed": 0, "failed": ["build"], "skipped": [], "results": []}
    # Measured programs link the Release runtime, and the C versions need `clang` on the PATH,
    # where the Windows installer does not put it.
    env = {"AVOCET_RT_DIR": str(target_dir() / "release")}
    if os.name == "nt" and not shutil.which("clang"):
        llvm = pathlib.Path(os.environ.get("ProgramFiles", "C:/Program Files"), "LLVM", "bin")
        env["PATH"] = os.pathsep.join([os.environ["PATH"], str(llvm)])
    suite, suite["results"] = nextest("speed", "--release", "--run-ignored", "only", *args, env=env)
    return suite


def environment(vulkan):
    return {
        "host": f"{platform.system()} {platform.release()} {platform.machine()}, {os.cpu_count()} threads",
        "tools": {
            "rustc": version("rustc", "--version"),
            "nextest": version("cargo", "nextest", "--version"),
            "wasmtime": version("wasmtime", "--version"),
            "vulkan": f"Vulkan {vulkan or 'not found'}",
        },
    }


def rerun(patterns):
    """Run failed tests of the report again and record those that pass.

    The other results still hold only if the sources and the environment are the same.
    """
    if not JSON_REPORT.is_file():
        print("There is no report to update. Run every test first.")
        return 1
    report = json.loads(JSON_REPORT.read_text("utf-8"))
    before = fingerprint()
    vulkan = vulkan_device()
    if report.get("schema") != SCHEMA or report["fingerprint"] != before:
        print("The sources changed after the report was written. Run every test again.")
        return 1
    current = environment(vulkan)
    if any(report[key] != value for key, value in current.items()):
        print("The machine or the tools changed after the report was written. Run every test again.")
        return 1
    suites = report["suites"]
    failed = [name for suite in suites.values() for name in suite["failed"]]
    if not failed:
        print("The report has no failed tests.")
        return verify()
    # A failed build, an unfinished nextest run or a failed prototype script is not a single test.
    if others := [name for name in failed if not re.fullmatch(r"avocet\S* \S+", name)]:
        print(f"Only single tests can run again, not: {', '.join(others)}. Run every test again.")
        return 1
    if unknown := [p for p in patterns if not any(p in name for name in failed)]:
        print(f"No failed test in the report matches: {', '.join(unknown)}")
        return 1

    runs = {"functional": lambda *args: functional(vulkan, *args), "speed": speed}
    for suite_name, run_suite in runs.items():
        suite = suites[suite_name]
        selected = [n for n in suite["failed"] if not patterns or any(p in n for p in patterns)]
        if not selected:
            continue
        tests = [name.split(" ", 1) for name in selected]
        new = run_suite("-E", " | ".join(f"(binary_id(={binary}) & test(={test}))" for binary, test in tests))
        if not set(new["failed"]) <= set(selected) or new["passed"] + len(new["failed"]) != len(selected):
            print(f"{suite_name}: the selected tests did not all run; the report was not changed.")
            return 1
        passed = [name for name in selected if name not in new["failed"]]
        suite["passed"] += len(passed)
        suite["failed"] = [name for name in suite["failed"] if name not in passed]
        suite["skipped"] = sorted({*suite["skipped"], *new["skipped"]})
        if passed:
            suite["rerun"] = suite.get("rerun", []) + passed
        if "results" in suite:
            results = {result["test"]: result for result in new["results"]}
            suite["results"] = [results.get(result["test"], result) for result in suite["results"]]
    return write(report)


def problems(report, expected):
    """Why `report` does not prove that the current sources pass."""
    if report.get("schema") != SCHEMA:
        return [f"unknown report schema {report.get('schema')!r}"]
    found = []
    if report.get("fingerprint") != expected:
        found.append("the sources changed after the tests ran")
    for name in SUITES:
        suite = report.get("suites", {}).get(name)
        if not suite or not suite.get("passed"):
            found.append(f"{name}: no passing tests recorded")
        elif suite["failed"]:
            found.append(f"{name}: failed: {', '.join(suite['failed'])}")
    return found


def markdown(report):
    lines = [
        "# 로컬 테스트 결과",
        "",
        "`python tools/run-local-tests.py`가 만든 파일이다. 직접 고치지 않는다.",
        "",
        f"- **날짜:** {report['date']}",
        f"- **기준 커밋:** {report['commit']}",
        f"- **환경:** {report['host']}, " + ", ".join(report["tools"].values()),
        f"- **소스 지문:** `{report['fingerprint']}`",
        "",
        "| 검사 | 통과 | 실패 | 건너뜀 | 시간(초) |",
        "| --- | ---: | ---: | ---: | ---: |",
    ]
    suites = report["suites"]
    for name, suite in suites.items():
        lines.append(
            f"| {name} | {suite['passed']} | {len(suite['failed'])} | {len(suite['skipped'])} | {suite['seconds']} |"
        )
    for title, key in (("실패", "failed"), ("다시 실행해 통과한 테스트", "rerun"), ("도구가 없어 건너뛴 검사", "skipped")):
        names = [name for suite in suites.values() for name in suite.get(key, [])]
        if names:
            lines += ["", f"## {title}", "", *(f"- `{name}`" for name in names)]
    lines += ["", "## 속도 측정", "", "```text"]
    for result in suites["speed"]["results"]:
        lines += [f"[{result['test']}]", *(f"  {line}" for line in result["output"]), ""]
    lines += ["```", "", "## 가장 오래 걸린 테스트", "", "| 테스트 | 시간(초) |", "| --- | ---: |"]
    lines += [f"| `{case['test']}` | {case['seconds']:.1f} |" for case in suites["functional"].get("slowest", [])]
    return "\n".join(lines) + "\n"


def verify():
    if not JSON_REPORT.is_file():
        found = [f"{JSON_REPORT.relative_to(ROOT).as_posix()} is missing"]
    else:
        try:
            found = problems(json.loads(JSON_REPORT.read_text("utf-8")), fingerprint())
        except ValueError as error:
            found = [f"unreadable report: {error}"]
    for problem in found:
        print(f"local test report: {problem}")
    if found:
        print("Run `python tools/run-local-tests.py` and commit docs/reports/local-tests.")
        return 1
    print("local test report: valid for these sources")
    return 0


def write(report):
    """Write the report unless the sources changed during the run, then check it."""
    if fingerprint() != report["fingerprint"]:
        print("The sources changed while the tests ran; no report was written. Run again.")
        return 1
    REPORTS.mkdir(parents=True, exist_ok=True)
    JSON_REPORT.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", "utf-8", newline="\n")
    MARKDOWN_REPORT.write_text(markdown(report), "utf-8", newline="\n")
    print(f"\nWrote {MARKDOWN_REPORT.name} and {JSON_REPORT.name} in {REPORTS}")
    return verify()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--speed", action="store_true", help="run and print only the speed measurements")
    mode.add_argument(
        "--rerun",
        nargs="*",
        metavar="TEST",
        help="run the failed tests of the report again and update it; TEST is a part of a test's name",
    )
    mode.add_argument("--verify", action="store_true", help="check the committed report")
    args = parser.parse_args()
    if args.verify:
        return verify()
    if args.rerun is not None:
        return rerun(args.rerun)
    if args.speed:
        suite = speed()
        for result in suite["results"]:
            print(f"\n[{result['test']}]", *result["output"], sep="\n  ")
        print(f"\nspeed: {suite['passed']} passed, {len(suite['failed'])} failed", *suite["failed"], sep="\n  ")
        return 1 if suite["failed"] else 0

    before = fingerprint()
    vulkan = vulkan_device()
    report = {
        "schema": SCHEMA,
        "fingerprint": before,
        "commit": git("rev-parse", "--short", "HEAD").strip(),
        "date": datetime.date.today().isoformat(),
        **environment(vulkan),
        # Speed runs last and alone, so nothing else loads the machine.
        "suites": {"functional": functional(vulkan), "prototype-parity": prototype_parity(), "speed": speed()},
    }
    return write(report)


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main())
