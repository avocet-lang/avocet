#!/usr/bin/env python3
"""Build a native release archive and optionally smoke-test the extracted copy."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import zipfile


ROOT = Path(__file__).resolve().parents[1]
TARGETS = (
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "riscv64gc-unknown-linux-gnu",
    "aarch64-apple-darwin",
    "x86_64-pc-windows-msvc",
)
DOCS = (
    "CHANGELOG.md",
    "docs/guides/installation.md",
    "docs/spec/avocet-spec.md",
    "docs/spec/avocet-spec.ko.md",
    "docs/spec/ai-json-v1.0.schema.json",
    "docs/reports/release-validation/v0.1.0-beta.1-release-validation.md",
    "docs/reports/release-validation/v0.1.0-beta.2-release-validation.md",
    "docs/reports/release-validation/v0.1.0-beta.3-release-validation.md",
    "docs/reports/release-validation/v0.1.0-beta.4-release-validation.md",
)


def host_triple():
    info = subprocess.check_output(["rustc", "-vV"], cwd=ROOT, text=True)
    for line in info.splitlines():
        if line.startswith("host: "):
            return line.split(": ", 1)[1].strip()
    return None


def build(target, offline):
    flags = ["--locked", "--offline"] if offline else ["--locked"]
    target_flags = [] if target == host_triple() else ["--target", target]
    executable = None
    command = [
        "cargo", "build", *flags, "--release", *target_flags,
        "-p", "avocet-cli", "--message-format=json-render-diagnostics",
    ]
    with subprocess.Popen(command, cwd=ROOT, stdout=subprocess.PIPE, text=True, encoding="utf-8") as cargo:
        for line in cargo.stdout:
            event = json.loads(line)
            if event["reason"] == "compiler-message":
                sys.stderr.write(event["message"].get("rendered") or "")
            if event["reason"] != "compiler-artifact":
                continue
            name = event["target"]["name"]
            if name == "avocet" and event["executable"]:
                executable = Path(event["executable"])
        if cargo.wait():
            raise RuntimeError("release cargo build failed")
    if executable is None:
        raise RuntimeError("cargo did not report the avocet executable")
    return executable


def package_runtime(runtime, executable, target, offline):
    """Build the static runtime with the `package-runtime` profile into the package."""
    windows = target.endswith("windows-msvc")
    runtime.mkdir()
    flags = ["--locked", "--offline"] if offline else ["--locked"]
    target_flags = [] if target == host_triple() else ["--target", target]
    probe = subprocess.run(
        ["cargo", "rustc", "--color=never", *flags, "--profile", "package-runtime", *target_flags, "-p", "avocet-rt",
         "--lib", "--crate-type", "staticlib", "--", "--print", "native-static-libs"],
        cwd=ROOT, text=True, encoding="utf-8", capture_output=True,
    )
    if probe.returncode:
        raise RuntimeError(f"building the packaged runtime failed:\n{probe.stderr}")
    built = executable.parent.parent / "package-runtime"
    if not windows:
        archive = runtime / "libavocet_rt.a"
        shutil.copy2(built / archive.name, archive)
        if "linux" in target:
            # The debug information of the Rust libraries would be most of a small program.
            # Function names stay, and the code that Avocet generates has no debug information.
            arch = target.split("-", 1)[0].replace("riscv64gc", "riscv64")
            strip = "strip" if target == host_triple() else f"{arch}-linux-gnu-strip"
            subprocess.run([strip, "--strip-debug", archive], check=True)
        return

    marker = "native-static-libs:"
    lines = [line.split(marker, 1)[1].split() for line in probe.stderr.splitlines() if marker in line]
    expected = (ROOT / "crates/avocet-codegen-cranelift/src/windows-native-static-libs.txt").read_text(encoding="utf-8").split()
    if len(lines) != 1 or lines[0] != expected:
        raise RuntimeError(f"runtime native-static-libs changed: expected {expected}, got {lines}; update the linker and verify its CRT")
    shutil.copy2(built / "avocet_rt.lib", runtime)


def create_archive(directory, windows, staging):
    if windows:
        archive = staging / f"{directory.name}.zip"
        with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as output:
            for path in sorted(directory.rglob("*")):
                if path.is_file():
                    output.write(path, path.relative_to(staging).as_posix())
    else:
        archive = staging / f"{directory.name}.tar.gz"
        with tarfile.open(archive, "w:gz", compresslevel=6) as output:
            output.add(directory, arcname=directory.name)
    return archive


def msvc_bin():
    """Find the host MSVC tools without relying on a developer prompt or PATH."""
    if os.environ.get("VCToolsInstallDir"):
        tools = Path(os.environ["VCToolsInstallDir"])
    else:
        roots = (os.environ.get("ProgramFiles(x86)"), os.environ.get("ProgramFiles"))
        vswhere = next((Path(root) / "Microsoft Visual Studio/Installer/vswhere.exe"
                        for root in roots if root and (Path(root) / "Microsoft Visual Studio/Installer/vswhere.exe").is_file()), None)
        if vswhere is None:
            raise RuntimeError("cannot find vswhere.exe for the native library smoke test")
        install = subprocess.check_output(
            [vswhere, "-latest", "-products", "*", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath", "-utf8"],
            text=True, encoding="utf-8",
        ).strip()
        if not install:
            raise RuntimeError("vswhere did not find the MSVC C++ tools")
        vc = Path(install) / "VC"
        version = (vc / "Auxiliary/Build/Microsoft.VCToolsVersion.default.txt").read_text(encoding="utf-8").strip()
        tools = vc / "Tools/MSVC" / version
    return tools / "bin/Hostx64/x64"


def windows_sdk_um_lib():
    """Find the host SDK import libraries without a developer-prompt environment."""
    import winreg

    root = os.environ.get("WindowsSdkDir")
    if not root:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows Kits\Installed Roots", 0, winreg.KEY_READ | winreg.KEY_WOW64_32KEY) as key:
            root = winreg.QueryValueEx(key, "KitsRoot10")[0]
    versions = []
    for version in (Path(root) / "Lib").iterdir():
        try:
            number = tuple(int(part) for part in version.name.split("."))
        except ValueError:
            continue
        path = version / "um/x64"
        if (path / "kernel32.lib").is_file():
            versions.append((number, path))
    if not versions:
        raise RuntimeError("cannot find the Windows SDK kernel32.lib")
    return max(versions)[1]


def smoke_test(archive, package, executable_name, version):
    # The working directory is outside the repository so link discovery can only
    # find the runtime next to the extracted CLI.
    with tempfile.TemporaryDirectory(prefix="avocet-release-smoke-") as temporary:
        location = Path(temporary)
        if archive.suffix == ".zip":
            with zipfile.ZipFile(archive) as input_archive:
                input_archive.extractall(location)
        else:
            with tarfile.open(archive, "r:gz") as input_archive:
                input_archive.extractall(location, filter="data")
        cli = location / package / executable_name
        env = os.environ.copy()
        for key in ("AVOCET_RT_DIR", "AVOCET_LINKER", "CARGO_TARGET_DIR"):
            env.pop(key, None)
        env.update(AVOCET_BACKEND="cpu", AVOCET_HAL_TRACE="1")

        def run(*args, expected=0):
            result = subprocess.run(
                [str(arg) for arg in args], cwd=location, env=env,
                text=True, encoding="utf-8", capture_output=True,
            )
            if result.returncode != expected:
                raise RuntimeError(f"{args} exited {result.returncode}:\n{result.stdout}{result.stderr}")
            return result

        banner = run(cli, "--version").stdout.strip()
        if not banner.endswith(f" {version}"):
            raise RuntimeError(f"unexpected package version: {banner}")

        # The packaged compiler must load embedded Avocet stdlib bodies without a checkout.
        body_source = (
            'use std.par\n'
            'pub fn main() { println("{par.sum_i64([1, 2, 3])}") }\n'
            'test "std body" { assert par.sum_i64([1, 2, 3]) == 6 }\n'
        )
        single = location / "stdlib-body.avo"
        single.write_text(body_source, encoding="utf-8")
        workspace = location / "stdlib-workspace"
        (workspace / "src").mkdir(parents=True)
        manifest = workspace / "Avocet.toml"
        manifest.write_text('[package]\nname = "app"\nversion = "0.1.0"\n', encoding="utf-8")
        (workspace / "src/main.avo").write_text(body_source, encoding="utf-8")
        body_output = location / "stdlib-programs"
        body_output.mkdir()
        for name, source in (("single", [single]), ("workspace", ["--manifest-path", manifest])):
            run(cli, "check", *source)
            tested = run(cli, "test", *source)
            if "1 passed; 0 failed" not in tested.stdout:
                raise RuntimeError(f"{name} stdlib body test did not run: {tested.stdout}")
            if run(cli, "run", *source).stdout.strip() != "6":
                raise RuntimeError(f"{name} stdlib body returned an unexpected result")
            body_program = body_output / (name + (".exe" if cli.suffix == ".exe" else ""))
            run(cli, "build", *source, "-o", body_program)
            if run(body_program).stdout.strip() != "6":
                raise RuntimeError(f"{name} built stdlib body returned an unexpected result")

        run(cli, "test", ROOT / "tests/ui/pass/bank_ok.avo")
        # The size gate uses the packaged Release runtime in both program profiles.
        size_source = location / "size-probe.avo"
        size_source.write_text('fn main() { println("hello") }\n', encoding="utf-8")
        for profile in ("debug", "release"):
            size_program = location / (f"size-{profile}" + (".exe" if cli.suffix == ".exe" else ""))
            options = ["--release"] if profile == "release" else []
            run(cli, "build", size_source, *options, "-o", size_program)
            output = run(size_program)
            if output.stdout.strip() != "hello" or size_program.stat().st_size > 1_000_000:
                raise RuntimeError(f"{profile} size gate failed: {size_program.stat().st_size} bytes, {output.stdout!r}")
        example = ROOT / "examples/gpu/scale_add.avo"
        program = location / ("scale_add.exe" if cli.suffix == ".exe" else "scale_add")
        run(cli, "build", "--release", "--fat", example, "-o", program)
        output = run(program)
        expected_output = "\n".join(["4", "2.5", "4.5", "6.5", "8.5"] * 3)
        if output.stdout.strip() != expected_output or "no_selected_gpu" not in output.stderr:
            raise RuntimeError(f"unexpected Fat Binary smoke result:\n{output.stdout}{output.stderr}")
        strict = run(cli, "run", "--strict-gpu", example, expected=102)
        if "avocet GPU error" not in strict.stderr:
            raise RuntimeError(f"missing strict GPU diagnostic:\n{strict.stderr}")

        if cli.suffix == ".exe":
            # Exclude every PATH entry that can find a Rust driver. The second pass places an
            # executable that fails if called where a different Rust toolchain could be found.
            blocked_names = ("rustc.exe", "rustc.cmd", "rustc.bat", "rustup.exe", "cargo.exe",
                             "gcc.exe", "gcc.cmd", "gcc.bat", "g++.exe")
            clean_path = os.pathsep.join(
                part for part in env.get("PATH", "").split(os.pathsep)
                if part and not any((Path(part) / name).is_file() for name in blocked_names)
            )
            if shutil.which("rustc", path=clean_path):
                raise RuntimeError("Rust is still available in the smoke-test PATH")
            if shutil.which("gcc", path=clean_path):
                raise RuntimeError("gcc is still available in the smoke-test PATH")
            env["PATH"] = clean_path
            tools = msvc_bin()
            fake_dir = location / "fake-rust"
            fake_dir.mkdir()
            fake = fake_dir / "rustc.exe"
            fake_source = fake_dir / "fake.c"
            fake_source.write_text(
                '__declspec(dllimport) void * __stdcall CreateFileW(const unsigned short *, unsigned long, unsigned long, void *, unsigned long, unsigned long, void *);\n'
                '__declspec(dllimport) int __stdcall CloseHandle(void *);\n'
                '__declspec(dllimport) void __stdcall ExitProcess(unsigned int);\n'
                'void main(void) { void *f = CreateFileW(L"rustc-called", 0x40000000, 0, 0, 2, 0x80, 0); '
                'if (f != (void *)-1) CloseHandle(f); ExitProcess(97); }\n',
                encoding="utf-8",
            )
            fake_obj = fake_dir / "fake.obj"
            subprocess.run([tools / "cl.exe", "/nologo", "/c", "/GS-", f"/Fo{fake_obj}", fake_source], check=True, cwd=location, env=env, capture_output=True)
            subprocess.run([tools / "link.exe", "/nologo", "/nodefaultlib", "/entry:main", "/subsystem:console", f"/LIBPATH:{windows_sdk_um_lib()}", f"/OUT:{fake}", fake_obj, "kernel32.lib"], check=True, cwd=location, env=env, capture_output=True)
            marker = location / "rustc-called"
            if subprocess.run([fake, "--edition", "2024"], capture_output=True, cwd=location, env=env).returncode != 97 or not marker.is_file():
                raise RuntimeError("fake rustc did not fail as expected")
            marker.unlink()
            work = location / "공백 한글 smoke"
            work.mkdir()
            source = work / "hello.avo"
            source.write_text('fn main() -> i32 {\n    println("hello")\n    return 7\n}\n', encoding="utf-8")
            trap = work / "trap.avo"
            trap.write_text('fn main() { assert false }\n', encoding="utf-8")
            # `libsmoke.a` is a COFF archive built by MSVC: its MinGW-style name must be
            # accepted without requiring gcc or a Rust compiler during the Avocet builds.
            header = work / "smoke.h"
            header.write_text("long long avocet_smoke_value(void);\n", encoding="utf-8")
            c_source = work / "smoke.c"
            c_source.write_text("long long avocet_smoke_value(void) { return 42; }\n", encoding="utf-8")
            obj = work / "smoke.obj"
            archive_lib = work / "libsmoke.a"
            subprocess.run([tools / "cl.exe", "/nologo", "/c", f"/Fo{obj}", c_source], cwd=work, env=env, check=True, capture_output=True)
            subprocess.run([tools / "lib.exe", "/nologo", f"/OUT:{archive_lib}", obj], cwd=work, env=env, check=True, capture_output=True)
            ffi_source = work / "ffi.avo"
            ffi_source.write_text('use c "smoke.h" as s\nfn main() {\n    let value = ffi { s.avocet_smoke_value() }\n    println(value)\n}\n', encoding="utf-8")
            # Avocet prefers lld-link, which CI machines have, so one case asks for link.exe.
            for case, path, linker in (
                ("no-rust", clean_path, "msvc"),
                ("fake-rust", str(fake_dir) + os.pathsep + clean_path, ""),
            ):
                env.update(PATH=path, AVOCET_LINKER=linker)
                for profile in ("debug", "release"):
                    options = ["--release"] if profile == "release" else []
                    output_path = work / f"{case}-{profile}.exe"
                    build = run(cli, "build", source, *options, "-o", output_path, "--verbose")
                    if profile == "release" and "LLVM -O3:" not in build.stdout + build.stderr:
                        raise RuntimeError(f"Release smoke did not use LLVM:\n{build.stdout}{build.stderr}")
                    if linker == "msvc" and "linked by MSVC link.exe" not in build.stdout + build.stderr:
                        raise RuntimeError(f"the build did not use link.exe:\n{build.stdout}{build.stderr}")
                    result = run(output_path, expected=7)
                    if result.stdout.strip() != "hello":
                        raise RuntimeError(f"unexpected native output: {result.stdout!r}")
                    trap_path = work / f"{case}-{profile}-trap.exe"
                    run(cli, "build", trap, *options, "-o", trap_path)
                    result = run(trap_path, expected=101)
                    if "contract or assertion failed" not in result.stderr:
                        raise RuntimeError(f"missing trap message: {result.stderr}")
                    ffi_path = work / f"{case}-{profile}-ffi.exe"
                    run(cli, "build", ffi_source, *options, "-I", work, "-L", work, "-l", "smoke", "-o", ffi_path)
                    ffi_result = run(ffi_path)
                    if ffi_result.stdout.strip() != "42":
                        raise RuntimeError(f"unexpected -l smoke output: {ffi_result.stdout!r}")
                    if marker.exists():
                        raise RuntimeError("the native build invoked rustc")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", nargs="?", choices=TARGETS, help="default: this machine")
    parser.add_argument("--output", type=Path, default=Path("dist"))
    parser.add_argument("--tag", help="require this release tag to match the workspace version")
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--smoke", action="store_true", help="run the extracted native archive on this host")
    args = parser.parse_args()
    if args.target is None:
        args.target = host_triple()
        if args.target not in TARGETS:
            parser.error(f"no release package for {args.target}")

    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    tag = f"v{version}"
    if args.tag is not None and args.tag != tag:
        parser.error(f"tag {args.tag!r} does not match workspace version {tag}")
    package = f"avocet-{tag}-{args.target}"
    args.output.mkdir(parents=True, exist_ok=True)
    binary = build(args.target, args.offline)
    with tempfile.TemporaryDirectory(prefix=".avocet-package-", dir=args.output.resolve()) as temporary:
        staging = Path(temporary)
        directory = staging / package
        (directory / "stdlib/std").mkdir(parents=True)
        shutil.copy2(binary, directory)
        package_runtime(directory / "avocet-runtime", binary, args.target, args.offline)
        for source in DOCS:
            shutil.copy2(ROOT / source, directory)
        for source in sorted((ROOT / "stdlib/std").glob("*.avo")):
            shutil.copy2(source, directory / "stdlib/std")

        archive = create_archive(directory, args.target.endswith("windows-msvc"), staging)
        if args.smoke:
            smoke_test(archive, package, binary.name, version)
            print("Extracted archive smoke checks passed")
        with archive.open("rb") as source:
            checksum = hashlib.file_digest(source, "sha256").hexdigest()
        digest = archive.with_name(f"{archive.name}.sha256")
        digest.write_text(f"{checksum}  {archive.name}\n", encoding="ascii")
        archive.replace(args.output / archive.name)
        digest.replace(args.output / digest.name)
        print(f"{checksum}  {args.output / archive.name}")


if __name__ == "__main__":
    main()
