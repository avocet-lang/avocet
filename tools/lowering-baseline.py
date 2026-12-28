#!/usr/bin/env python3
"""Baseline recording, comparison, dependency checking, and measurement for MLIR `lower.rs`.

Subcommands:
  record   Record full lowering baseline dumps + workspace LLVM IR + manifest.json
  compare  Compare two baseline directories and fail on any discrepancy or file mismatch
  deps     Verify module dependency graph, mutable field write rules, and pub(super) usage
  measure  Measure MIR -> MLIR lowering time, full compile time, Peak RSS, and determinism
"""

from __future__ import annotations

import argparse
import ctypes
import difflib
import hashlib
import json
import os
import pathlib
import platform
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from typing import Any

ROOT = pathlib.Path(__file__).resolve().parent.parent
MLIR_SRC = ROOT / "crates" / "avocet-codegen-mlir" / "src"
BASELINE_TEST_FILTER = "lower::baseline::lowering_baseline"

# Fixed representative compilation targets for `measure` (Section 6.6).
DEFAULT_MEASURE_BUILD_TARGETS = [
    {"id": "large_records_enums", "mode": "native", "path": "tests/llvm_values/records_enums.avo"},
    {"id": "ffi_field_read", "mode": "native", "path": "tests/ffi_data/field_read.avo", "compile_only": True},
    {"id": "async_scope", "mode": "native", "path": "tests/ui/pass/async_task_scope_fetch_pair.avo"},
    {"id": "par_std_par", "mode": "native", "path": "tests/benchmarks/vec_dot.avo"},
    {"id": "wasm_sample", "mode": "wasm", "path": "tests/wasm/basic_math.avo"},
]

# Section 3.5 allowed inter-module dependencies.
BASE_LOWER_ITEMS = {
    "FnLowerer",
    "SlotKey",
    "Displaced",
    "EnumDefs",
    "DirectListParams",
    "StructFieldTys",
    "ForeignSigs",
    "MAP_CURSOR_BYTES",
    "CRecordBox",
    "MlirLowerOptions",
    "ty_to_mlir",
    "ty_to_mlir_ret",
    "fresh_val",
    "slot_ty",
    "emit_default_value",
    "mark_inline_hint",
}

TIER_UP_TO_CHECKED = {
    "consts",
    "descriptors",
    "layout",
    "slots",
    "coerce",
    "places",
    "checked_ops",
}
TIER_DOMAIN = {
    "contracts",
    "par_kernel",
    "native_par",
    "ffi",
    "py",
    "runtime_calls",
}

ALLOWED_DEPS: dict[str, set[str]] = {
    "consts": set(),
    "descriptors": set(),
    "layout": {"descriptors"},
    "slots": {"layout"},
    "coerce": {"layout"},
    "places": {"consts", "descriptors", "layout", "slots", "coerce"},
    "checked_ops": {"layout", "coerce", "places"},
    "contracts": set(TIER_UP_TO_CHECKED),
    "par_kernel": set(TIER_UP_TO_CHECKED),
    "ffi": set(TIER_UP_TO_CHECKED),
    "py": set(TIER_UP_TO_CHECKED),
    "runtime_calls": set(TIER_UP_TO_CHECKED),
    "native_par": set(TIER_UP_TO_CHECKED) | {"par_kernel"},
    "promote": {"layout", "runtime_calls"},
    "aggregates": set(TIER_UP_TO_CHECKED),
    "collection_calls": set(TIER_UP_TO_CHECKED),
    "calls": set(TIER_UP_TO_CHECKED) | set(TIER_DOMAIN) | {"collection_calls"},
    "rvalues": set(TIER_UP_TO_CHECKED) | set(TIER_DOMAIN) | {"aggregates", "collection_calls", "calls"},
    "terminators": {"places", "coerce", "layout"},
    "insts": (
        set(TIER_UP_TO_CHECKED)
        | set(TIER_DOMAIN)
        | {"aggregates", "collection_calls", "calls", "rvalues", "promote"}
    ),
    "lower": (
        set(TIER_UP_TO_CHECKED)
        | set(TIER_DOMAIN)
        | {"aggregates", "collection_calls", "calls", "rvalues", "promote", "insts", "terminators"}
    ),
}

# Section 3.5 mutable field ownership rules.
MUTABLE_FIELD_OWNERS: dict[str, set[str]] = {
    "next_ssa": {"lower", "contracts"},
    "slotted": {"slots"},
    "direct_ssa": {"slots", "places"},
    "native_par": {"native_par"},
    "extra_blocks": {"terminators", "lower"},
    "par_unsupported": {"par_kernel"},
    "invariant_record": {"contracts"},
    "invariant_guard": {"contracts"},
}

MUTATING_METHODS = {
    "push",
    "pop",
    "insert",
    "remove",
    "clear",
    "truncate",
    "extend",
    "retain",
    "entry",
    "drain",
    "append",
    "swap",
    "take",
    "replace",
    "splice",
    "sort",
    "sort_by",
    "dedup",
    "get_mut",
    "iter_mut",
    "values_mut",
}


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def run_cmd(
    cmd: list[str],
    *,
    cwd: pathlib.Path | None = None,
    env: dict[str, str] | None = None,
    check: bool = True,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        cmd,
        cwd=str(cwd or ROOT),
        env=env,
        text=True,
        encoding="utf-8",
        errors="replace",
        capture_output=True,
        check=check,
    )


def find_clang() -> str | None:
    explicit = os.environ.get("AVOCET_LLVM_CLANG", "").strip()
    candidates = [explicit] if explicit else []
    candidates.extend(["clang", "clang-20", "clang-19", "clang-18", "clang-17"])
    if os.name == "nt":
        for var in ("ProgramFiles", "ProgramW6432"):
            root = os.environ.get(var)
            if root:
                candidates.append(str(pathlib.Path(root) / "LLVM" / "bin" / "clang.exe"))
    for cand in candidates:
        if not cand:
            continue
        try:
            res = subprocess.run(
                [cand, "--version"],
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="replace",
                check=False,
            )
            if res.returncode == 0:
                return cand
        except OSError:
            continue
    return None


def tool_version(cmd: list[str]) -> str | None:
    try:
        res = subprocess.run(
            cmd,
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            check=False,
        )
        if res.returncode == 0:
            return res.stdout.strip()
    except OSError:
        pass
    return None


def git_info(repo_dir: pathlib.Path) -> dict[str, Any]:
    commit = run_cmd(["git", "rev-parse", "HEAD"], cwd=repo_dir).stdout.strip()
    status = run_cmd(["git", "status", "--porcelain"], cwd=repo_dir).stdout.strip()
    return {"commit": commit, "dirty": bool(status), "status_lines": status.splitlines() if status else []}


def collect_reproducibility(
    repo_dir: pathlib.Path,
    *,
    profile: str,
    command: list[str],
    env_subset: dict[str, str],
) -> dict[str, Any]:
    info = git_info(repo_dir)
    clang = find_clang()
    rustc_vv = tool_version(["rustc", "-Vv"]) or ""
    host_target = ""
    for line in rustc_vv.splitlines():
        if line.startswith("host:"):
            host_target = line.split(":", 1)[1].strip()
            break

    cargo_lock = repo_dir / "Cargo.lock"
    baseline_rs = repo_dir / "crates" / "avocet-codegen-mlir" / "src" / "lower" / "baseline.rs"
    script_py = repo_dir / "tools" / "lowering-baseline.py"
    return {
        "commit": info["commit"],
        "dirty": info["dirty"],
        "profile": profile,
        "target": host_target,
        "rustflags": os.environ.get("RUSTFLAGS", ""),
        "features": "avocet-codegen-mlir/mlir",
        "platform": platform.platform(),
        "tools": {
            "rustc": rustc_vv,
            "cargo": tool_version(["cargo", "-V"]),
            "cargo_nextest": tool_version(["cargo", "nextest", "-V"]),
            "clang_bin": clang,
            "clang": tool_version([clang, "--version"]) if clang else None,
            "python": sys.version.splitlines()[0],
            "wasmtime": tool_version(["wasmtime", "--version"]),
        },
        "cargo_lock_sha256": sha256_file(cargo_lock) if cargo_lock.is_file() else None,
        "harness_sha256": {
            "crates/avocet-codegen-mlir/src/lower/baseline.rs": (
                sha256_file(baseline_rs) if baseline_rs.is_file() else None
            ),
            "tools/lowering-baseline.py": sha256_file(script_py) if script_py.is_file() else None,
        },
        "command": command,
        "env": env_subset,
    }


def list_files_on_disk(out_dir: pathlib.Path) -> dict[str, str]:
    actual: dict[str, str] = {}
    for path in sorted(out_dir.rglob("*")):
        if not path.is_file():
            continue
        rel = path.relative_to(out_dir).as_posix()
        if rel == "manifest.json":
            continue
        actual[rel] = sha256_file(path)
    return actual


def record_workspaces(
    repo_dir: pathlib.Path,
    out_dir: pathlib.Path,
    target_dir: pathlib.Path,
    profile: str,
    files: dict[str, str],
) -> dict[str, Any]:
    ws_root = repo_dir / "tests" / "workspaces"
    if not ws_root.is_dir():
        return {}

    build_cmd = ["cargo", "build", "--offline", "-p", "avocet-cli", "--features", "mlir"]
    if profile == "release":
        build_cmd.append("--release")
    env = os.environ.copy()
    env["CARGO_TARGET_DIR"] = str(target_dir)
    res = run_cmd(build_cmd, cwd=repo_dir, env=env, check=False)
    if res.returncode != 0:
        raise RuntimeError(f"failed to build avocet-cli:\n{res.stdout}\n{res.stderr}")

    exe_name = "avocet.exe" if os.name == "nt" else "avocet"
    avocet_bin = target_dir / ("release" if profile == "release" else "debug") / exe_name
    if not avocet_bin.is_file():
        raise RuntimeError(f"avocet binary not found at {avocet_bin}")

    results: dict[str, Any] = {}
    with tempfile.TemporaryDirectory(prefix="avocet_ws_baseline_") as tmp:
        tmp_path = pathlib.Path(tmp)
        for ws_dir in sorted(p for p in ws_root.iterdir() if p.is_dir()):
            manifest = ws_dir / "Avocet.toml"
            if not manifest.is_file():
                continue
            ws_name = ws_dir.name
            ir_rel = f"workspaces/{ws_name}.ll"
            ir_path = out_dir / ir_rel
            ir_path.parent.mkdir(parents=True, exist_ok=True)
            exe_out = tmp_path / f"{ws_name}{'.exe' if os.name == 'nt' else ''}"
            cmd = [
                str(avocet_bin),
                "build",
                "--release",
                "--manifest-path",
                str(manifest),
                "--emit-llvm-ir",
                str(ir_path),
                "-o",
                str(exe_out),
            ]
            # Multi-member workspaces with an `app` package build that binary package.
            if (ws_dir / "app" / "Avocet.toml").is_file():
                cmd.extend(["--package", "app"])
            out = run_cmd(cmd, cwd=repo_dir, env=env, check=False)
            if out.returncode == 0 and ir_path.is_file():
                sha = sha256_file(ir_path)
                files[ir_rel] = sha
                results[ws_name] = {
                    "status": "ok",
                    "ir_file": ir_rel,
                    "ir_sha256": sha,
                }
            else:
                if ir_path.exists():
                    ir_path.unlink()
                results[ws_name] = {
                    "status": "err",
                    "returncode": out.returncode,
                    "stdout": out.stdout.replace(str(repo_dir), "<ROOT>"),
                    "stderr": out.stderr.replace(str(repo_dir), "<ROOT>"),
                    "ir_file": None,
                    "ir_sha256": None,
                }
    return results


def cmd_record(args: argparse.Namespace) -> int:
    out_dir = pathlib.Path(args.out).resolve()
    if out_dir.exists():
        shutil.rmtree(out_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    target_dir = (ROOT / "target").resolve()
    worktree_dir: pathlib.Path | None = None
    repo_dir = ROOT

    try:
        if args.commit:
            resolved = run_cmd(["git", "rev-parse", "--verify", f"{args.commit}^{{commit}}"]).stdout.strip()
            wt_root = target_dir / "lowering-baseline" / "_worktrees"
            wt_root.mkdir(parents=True, exist_ok=True)
            worktree_dir = wt_root / f"wt_{resolved[:12]}_{os.getpid()}"
            if worktree_dir.exists():
                run_cmd(["git", "worktree", "remove", "--force", str(worktree_dir)], check=False)
                shutil.rmtree(worktree_dir, ignore_errors=True)
            run_cmd(["git", "worktree", "add", "--detach", str(worktree_dir), resolved])
            repo_dir = worktree_dir
        else:
            info = git_info(repo_dir)
            if info["dirty"] and not args.allow_dirty:
                print(
                    "error: working tree has uncommitted changes; pass --commit <rev> or --allow-dirty",
                    file=sys.stderr,
                )
                return 2

        cargo_cmd = [
            "cargo",
            "test",
            "--offline",
            "-p",
            "avocet-codegen-mlir",
            "--features",
            "mlir",
            "--lib",
            BASELINE_TEST_FILTER,
        ]
        if args.profile == "release":
            cargo_cmd.insert(2, "--release")
        cargo_cmd.extend(["--", "--exact", "--nocapture"])

        env = os.environ.copy()
        env["AVOCET_LOWERING_BASELINE"] = str(out_dir)
        env["CARGO_TARGET_DIR"] = str(target_dir)

        print(f"Recording lowering baseline from {repo_dir} into {out_dir} ({args.profile})...")
        t0 = time.perf_counter()
        res = run_cmd(cargo_cmd, cwd=repo_dir, env=env, check=False)
        elapsed = time.perf_counter() - t0
        if res.returncode != 0:
            print(res.stdout)
            print(res.stderr, file=sys.stderr)
            return res.returncode

        manifest_path = out_dir / "manifest.json"
        if not manifest_path.is_file():
            print("error: harness did not produce manifest.json", file=sys.stderr)
            return 1
        manifest = json.loads(manifest_path.read_text("utf-8"))
        files: dict[str, str] = manifest.get("files", {})

        if args.skip_workspaces:
            workspaces = {}
        else:
            workspaces = record_workspaces(repo_dir, out_dir, target_dir, args.profile, files)

        manifest["workspaces"] = workspaces
        manifest["files"] = dict(sorted(files.items()))
        manifest["reproducibility"] = collect_reproducibility(
            repo_dir,
            profile=args.profile,
            command=cargo_cmd,
            env_subset={
                "AVOCET_LOWERING_BASELINE": "<OUT_DIR>",
                "AVOCET_LLVM_CLANG": os.environ.get("AVOCET_LLVM_CLANG", ""),
                "RUSTFLAGS": os.environ.get("RUSTFLAGS", ""),
            },
        )
        manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

        actual_files = list_files_on_disk(out_dir)
        if actual_files != manifest["files"]:
            print("error: recorded manifest files do not match files on disk", file=sys.stderr)
            return 1

        manifest_sha = sha256_file(manifest_path)
        summary = manifest["summary"]
        print(
            f"Recorded {summary['total_inputs']} inputs "
            f"(check lowered={summary['check_lowered']}, codegen lowered={summary['codegen_lowered']}, "
            f"avocet ops={len(summary['avocet_ops_seen'])}, files={len(actual_files)}, "
            f"workspaces={len(workspaces)}) in {elapsed:.2f}s"
        )
        print(f"manifest.json SHA-256: {manifest_sha}")
        return 0
    finally:
        if worktree_dir is not None:
            run_cmd(["git", "worktree", "remove", "--force", str(worktree_dir)], check=False)
            shutil.rmtree(worktree_dir, ignore_errors=True)


def verify_dir_integrity(label: str, base_dir: pathlib.Path, manifest: dict[str, Any], errors: list[str]) -> None:
    expected = manifest.get("files", {})
    actual = list_files_on_disk(base_dir)
    only_manifest = sorted(set(expected) - set(actual))
    only_disk = sorted(set(actual) - set(expected))
    for rel in only_manifest:
        errors.append(f"[{label}] missing file listed in manifest: {rel}")
    for rel in only_disk:
        errors.append(f"[{label}] unlisted file present on disk: {rel}")
    for rel in sorted(set(expected) & set(actual)):
        if expected[rel] != actual[rel]:
            errors.append(
                f"[{label}] file hash mismatch on disk for {rel}: "
                f"manifest={expected[rel][:16]} actual={actual[rel][:16]}"
            )


def cmd_compare(args: argparse.Namespace) -> int:
    dir_a = pathlib.Path(args.dir_a).resolve()
    dir_b = pathlib.Path(args.dir_b).resolve()
    man_a_path = dir_a / "manifest.json"
    man_b_path = dir_b / "manifest.json"
    if not man_a_path.is_file() or not man_b_path.is_file():
        print("error: both directories must contain manifest.json", file=sys.stderr)
        return 1

    man_a = json.loads(man_a_path.read_text("utf-8"))
    man_b = json.loads(man_b_path.read_text("utf-8"))
    errors: list[str] = []

    verify_dir_integrity("A", dir_a, man_a, errors)
    verify_dir_integrity("B", dir_b, man_b, errors)

    inputs_a = {item["id"]: item for item in man_a.get("inputs", [])}
    inputs_b = {item["id"]: item for item in man_b.get("inputs", [])}

    for missing in sorted(set(inputs_a) - set(inputs_b)):
        errors.append(f"input only in A: {missing}")
    for extra in sorted(set(inputs_b) - set(inputs_a)):
        errors.append(f"input only in B: {extra}")

    for key in sorted(set(inputs_a) & set(inputs_b)):
        rec_a = inputs_a[key]
        rec_b = inputs_b[key]
        if rec_a != rec_b:
            diffs = []
            for field in sorted(set(rec_a) | set(rec_b)):
                if rec_a.get(field) != rec_b.get(field):
                    diffs.append(field)
            errors.append(f"input '{key}' differs in fields: {', '.join(diffs)}")

    ws_a = man_a.get("workspaces", {})
    ws_b = man_b.get("workspaces", {})
    if ws_a != ws_b:
        for ws in sorted(set(ws_a) | set(ws_b)):
            if ws_a.get(ws) != ws_b.get(ws):
                errors.append(f"workspace '{ws}' differs")

    files_a = man_a.get("files", {})
    files_b = man_b.get("files", {})
    for rel in sorted(set(files_a) - set(files_b)):
        errors.append(f"file only in A: {rel}")
    for rel in sorted(set(files_b) - set(files_a)):
        errors.append(f"file only in B: {rel}")

    diff_previews = 0
    for rel in sorted(set(files_a) & set(files_b)):
        if files_a[rel] != files_b[rel]:
            errors.append(
                f"file content differs: {rel} (A={files_a[rel][:16]} B={files_b[rel][:16]})"
            )
            if diff_previews < 5 and (dir_a / rel).is_file() and (dir_b / rel).is_file():
                diff_previews += 1
                a_lines = (dir_a / rel).read_text("utf-8", errors="replace").splitlines()
                b_lines = (dir_b / rel).read_text("utf-8", errors="replace").splitlines()
                preview = list(difflib.unified_diff(a_lines, b_lines, fromfile=f"A/{rel}", tofile=f"B/{rel}", n=2))
                for line in preview[:30]:
                    errors.append(f"  {line}")

    if errors:
        print(f"FAIL: {len(errors)} difference(s) found between {dir_a} and {dir_b}:")
        for err in errors[:100]:
            print(f"  - {err}")
        if len(errors) > 100:
            print(f"  ... ({len(errors) - 100} more)")
        return 1

    print(
        f"OK: 0 differences ({len(inputs_a)} inputs, {len(files_a)} files, "
        f"{len(ws_a)} workspaces)"
    )
    return 0


# ---------------------------------------------------------------------------
# `deps` subcommand (Section 3.5)
# ---------------------------------------------------------------------------

def strip_rust_comments_strings_and_tests(text: str) -> list[tuple[int, str]]:
    """Return (1-based line_no, code_without_comments_and_strings) excluding #[cfg(test)] items."""
    out_chars: list[str] = []
    n = len(text)
    i = 0
    while i < n:
        ch = text[i]
        if ch == "/" and i + 1 < n and text[i + 1] == "/":
            while i < n and text[i] != "\n":
                i += 1
            continue
        if ch == "/" and i + 1 < n and text[i + 1] == "*":
            i += 2
            depth = 1
            while i + 1 < n and depth > 0:
                if text[i] == "/" and text[i + 1] == "*":
                    depth += 1
                    i += 2
                elif text[i] == "*" and text[i + 1] == "/":
                    depth -= 1
                    i += 2
                else:
                    if text[i] == "\n":
                        out_chars.append("\n")
                    i += 1
            continue
        if ch == "r" and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] in "_bc")):
            j = i + 1
            hashes = 0
            while j < n and text[j] == "#":
                hashes += 1
                j += 1
            if j < n and text[j] == '"':
                j += 1
                out_chars.append('""')
                while j < n:
                    if text[j] == "\n":
                        out_chars.append("\n")
                    if text[j] == '"' and text[j + 1 : j + 1 + hashes] == "#" * hashes:
                        j = j + 1 + hashes
                        break
                    j += 1
                i = j
                continue
        if ch == '"':
            out_chars.append('""')
            i += 1
            while i < n:
                if text[i] == "\\":
                    i += 2
                    continue
                if text[i] == "\n":
                    out_chars.append("\n")
                if text[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        out_chars.append(ch)
        i += 1

    cleaned = "".join(out_chars)
    lines = cleaned.splitlines()

    # Drop #[cfg(test)] blocks (e.g., `#[cfg(test)]\nmod ... { ... }` or `#[cfg(test)]\nmod foo;`).
    result: list[tuple[int, str]] = []
    idx = 0
    while idx < len(lines):
        if re.match(r"^\s*#\[cfg\(test\)\]", lines[idx]):
            idx += 1
            brace_depth = 0
            saw_brace = False
            while idx < len(lines):
                line = lines[idx]
                if "{" in line:
                    saw_brace = True
                brace_depth += line.count("{") - line.count("}")
                idx += 1
                if saw_brace and brace_depth <= 0:
                    break
                if not saw_brace and ";" in line:
                    break
            continue
        result.append((idx + 1, lines[idx]))
        idx += 1
    return result


def collect_lower_modules() -> dict[str, pathlib.Path]:
    mods: dict[str, pathlib.Path] = {"lower": MLIR_SRC / "lower.rs"}
    native_par = MLIR_SRC / "native_par.rs"
    if native_par.is_file():
        mods["native_par"] = native_par
    lower_dir = MLIR_SRC / "lower"
    if lower_dir.is_dir():
        for path in sorted(lower_dir.glob("*.rs")):
            if path.stem == "baseline":
                continue
            mods[path.stem] = path
    return mods


def cmd_deps(_args: argparse.Namespace) -> int:
    modules = collect_lower_modules()
    cleaned_by_mod: dict[str, list[tuple[int, str]]] = {
        name: strip_rust_comments_strings_and_tests(path.read_text("utf-8"))
        for name, path in modules.items()
    }

    # 1. Index definitions (methods inside `impl FnLowerer` and free functions/types) + visibilities.
    method_owner: dict[str, str] = {}
    free_owner: dict[str, str] = {}
    pub_super_items: list[tuple[str, str, int]] = []  # (mod, symbol, line_no)

    fn_re = re.compile(
        r"^\s*(?P<vis>pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:unsafe\s+)?fn\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)\b"
    )
    item_pub_super_re = re.compile(
        r"^\s*pub\(super\)\s+(?:(?:const|unsafe)\s+)?(?:fn|struct|enum|type|const|static)\s+(?P<name>[A-Za-z_][A-Za-z0-9_]*)\b"
    )
    impl_fn_lowerer_re = re.compile(r"^\s*impl(?:<[^>]*>)?\s+FnLowerer\b")

    for mod_name, lines in cleaned_by_mod.items():
        in_impl_fn_lowerer = False
        impl_depth = 0
        brace_depth = 0
        for line_no, line in lines:
            if not in_impl_fn_lowerer and impl_fn_lowerer_re.match(line):
                in_impl_fn_lowerer = True
                impl_depth = brace_depth
            m_fn = fn_re.match(line)
            if m_fn:
                sym = m_fn.group("name")
                if in_impl_fn_lowerer and brace_depth == impl_depth + 1:
                    method_owner[sym] = mod_name
                elif brace_depth == 0:
                    free_owner[sym] = mod_name
            if mod_name != "lower":
                m_ps = item_pub_super_re.match(line)
                if m_ps and (brace_depth == 0 or (in_impl_fn_lowerer and brace_depth == impl_depth + 1)):
                    pub_super_items.append((mod_name, m_ps.group("name"), line_no))
            brace_depth += line.count("{") - line.count("}")
            if in_impl_fn_lowerer and brace_depth <= impl_depth:
                in_impl_fn_lowerer = False

    errors: list[str] = []

    # 2. Check cross-module calls against ALLOWED_DEPS.
    method_call_re = re.compile(r"\b(?:self|lowerer)\.([A-Za-z_][A-Za-z0-9_]*)\s*\(")
    self_assoc_re = re.compile(r"\b(?:Self|FnLowerer)::([A-Za-z_][A-Za-z0-9_]*)\s*\(")
    super_path_re = re.compile(r"\bsuper::([A-Za-z_][A-Za-z0-9_]*)::([A-Za-z_][A-Za-z0-9_]*)")
    free_call_re = re.compile(r"(?<![.\w:])([A-Za-z_][A-Za-z0-9_]*)\s*\(")

    def check_edge(caller_mod: str, callee_mod: str, sym: str, line_no: int) -> None:
        if caller_mod == callee_mod:
            return
        if callee_mod == "lower" and sym in BASE_LOWER_ITEMS:
            return
        # Before phases 1-4 move helpers out of `lower.rs`, `native_par.rs` calls them in `lower`.
        if caller_mod == "native_par" and callee_mod == "lower":
            return
        allowed = ALLOWED_DEPS.get(caller_mod, set())
        if callee_mod not in allowed:
            errors.append(
                f"forbidden dependency: {caller_mod} -> {callee_mod}::{sym} "
                f"({modules[caller_mod].relative_to(ROOT).as_posix()}:{line_no})"
            )
        elif caller_mod == "native_par" and callee_mod == "par_kernel" and sym != "kernel_expr_kind":
            errors.append(
                f"forbidden dependency: native_par may only call par_kernel::kernel_expr_kind, "
                f"found {sym} ({modules[caller_mod].relative_to(ROOT).as_posix()}:{line_no})"
            )

    for mod_name, lines in cleaned_by_mod.items():
        for line_no, line in lines:
            for m in method_call_re.finditer(line):
                sym = m.group(1)
                if sym in method_owner:
                    check_edge(mod_name, method_owner[sym], sym, line_no)
            for m in self_assoc_re.finditer(line):
                sym = m.group(1)
                if sym in method_owner:
                    check_edge(mod_name, method_owner[sym], sym, line_no)
            for m in super_path_re.finditer(line):
                target_mod, sym = m.group(1), m.group(2)
                if target_mod in modules:
                    check_edge(mod_name, target_mod, sym, line_no)
            for m in free_call_re.finditer(line):
                sym = m.group(1)
                if sym in free_owner:
                    check_edge(mod_name, free_owner[sym], sym, line_no)

    # 3. Check mutable field writes against MUTABLE_FIELD_OWNERS.
    field_names = "|".join(MUTABLE_FIELD_OWNERS.keys())
    direct_assign_re = re.compile(
        rf"\b(?:self|lowerer)\.(?P<field>{field_names})\s*(?:=[^=]|\+=|-=)"
    )
    mut_ref_re = re.compile(rf"&mut\s+(?:self|lowerer)\.(?P<field>{field_names})\b")
    mut_method_re = re.compile(
        rf"\b(?:self|lowerer)\.(?P<field>{field_names})(?:\.[A-Za-z0-9_]+)*\.(?P<meth>[A-Za-z_][A-Za-z0-9_]*)\s*\("
    )

    for mod_name, lines in cleaned_by_mod.items():
        current_fn = ""
        for line_no, line in lines:
            m_fn = fn_re.match(line)
            if m_fn:
                current_fn = m_fn.group("name")
            written_fields: list[str] = []
            for m in direct_assign_re.finditer(line):
                written_fields.append(m.group("field"))
            for m in mut_ref_re.finditer(line):
                written_fields.append(m.group("field"))
            for m in mut_method_re.finditer(line):
                if m.group("meth") in MUTATING_METHODS:
                    written_fields.append(m.group("field"))
            for field in written_fields:
                owners = MUTABLE_FIELD_OWNERS[field]
                if mod_name in owners:
                    # `lower` may only mutate `next_ssa` inside `fresh_val` (once `contracts` exists)
                    # and `extra_blocks` inside `lower_cfg_body` (once `terminators` exists).
                    if mod_name == "lower" and field == "next_ssa" and "contracts" in modules:
                        if current_fn != "fresh_val":
                            errors.append(
                                f"mutable field violation: lower::{current_fn} mutates next_ssa "
                                f"({modules[mod_name].relative_to(ROOT).as_posix()}:{line_no})"
                            )
                    continue
                # Before the owning child module is created, the code still resides in `lower.rs`.
                if mod_name == "lower" and not any(o in modules for o in owners):
                    continue
                # Special staged case: `slots.rs` gets free functions at 3a, while `FnLowerer::new`
                # and entry prologue move at 8a/8b.
                if (
                    mod_name == "lower"
                    and field in ("slotted", "direct_ssa")
                    and current_fn in ("new", "lower_cfg_body")
                ):
                    continue
                if (
                    mod_name == "lower"
                    and field == "direct_ssa"
                    and "places" not in modules
                ):
                    continue
                errors.append(
                    f"mutable field violation: {mod_name}::{current_fn} mutates `{field}` "
                    f"(allowed: {sorted(owners)}) "
                    f"({modules[mod_name].relative_to(ROOT).as_posix()}:{line_no})"
                )

    # 4. Check every `pub(super)` item in child modules has an external caller.
    joined_by_mod = {
        name: "\n".join(line for _, line in lines)
        for name, lines in cleaned_by_mod.items()
    }
    for mod_name, sym, line_no in pub_super_items:
        pat = re.compile(rf"\b{re.escape(sym)}\b")
        used_outside = any(
            other != mod_name and pat.search(text)
            for other, text in joined_by_mod.items()
        )
        if not used_outside:
            errors.append(
                f"unused pub(super): {mod_name}::{sym} has no caller outside {mod_name} "
                f"({modules[mod_name].relative_to(ROOT).as_posix()}:{line_no})"
            )

    if errors:
        print(f"FAIL: {len(errors)} dependency/state rule violation(s):")
        for err in errors:
            print(f"  - {err}")
        return 1

    print(
        f"OK: deps check passed ({len(modules)} module(s), "
        f"{len(method_owner)} methods, {len(free_owner)} free fns, "
        f"{len(pub_super_items)} pub(super) items verified)"
    )
    return 0


# ---------------------------------------------------------------------------
# `measure` subcommand (Section 6.6)
# ---------------------------------------------------------------------------

def run_with_peak_rss(
    cmd: list[str],
    *,
    cwd: pathlib.Path,
    env: dict[str, str],
) -> tuple[int, str, str, float, int]:
    """Run subprocess and return (returncode, stdout, stderr, elapsed_ms, peak_rss_bytes)."""
    t0 = time.perf_counter()
    if os.name == "nt":
        class PROCESS_MEMORY_COUNTERS(ctypes.Structure):
            _fields_ = [
                ("cb", ctypes.c_ulong),
                ("PageFaultCount", ctypes.c_ulong),
                ("PeakWorkingSetSize", ctypes.c_size_t),
                ("WorkingSetSize", ctypes.c_size_t),
                ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                ("QuotaPagedPoolUsage", ctypes.c_size_t),
                ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                ("PagefileUsage", ctypes.c_size_t),
                ("PeakPagefileUsage", ctypes.c_size_t),
            ]

        proc = subprocess.Popen(
            cmd,
            cwd=str(cwd),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
        )
        stdout, stderr = proc.communicate()
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        peak = 0
        try:
            counters = PROCESS_MEMORY_COUNTERS()
            counters.cb = ctypes.sizeof(PROCESS_MEMORY_COUNTERS)
            if ctypes.windll.psapi.GetProcessMemoryInfo(
                int(proc._handle), ctypes.byref(counters), counters.cb
            ):
                peak = int(counters.PeakWorkingSetSize)
        except Exception:
            peak = 0
        return proc.returncode, stdout, stderr, elapsed_ms, peak

    import resource  # type: ignore[import-not-found]

    proc = subprocess.Popen(
        cmd,
        cwd=str(cwd),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    stdout, stderr = proc.communicate()
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    # On Linux, ru_maxrss is in KiB.
    ru = resource.getrusage(resource.RUSAGE_CHILDREN)
    peak = int(ru.ru_maxrss) * 1024
    return proc.returncode, stdout, stderr, elapsed_ms, peak


def find_release_test_binary(repo_dir: pathlib.Path, target_dir: pathlib.Path) -> pathlib.Path:
    env = os.environ.copy()
    env["CARGO_TARGET_DIR"] = str(target_dir)
    cmd = [
        "cargo",
        "test",
        "--offline",
        "--release",
        "-p",
        "avocet-codegen-mlir",
        "--features",
        "mlir",
        "--lib",
        "--no-run",
        "--message-format=json",
    ]
    res = run_cmd(cmd, cwd=repo_dir, env=env, check=False)
    if res.returncode != 0:
        raise RuntimeError(f"failed to build release test harness:\n{res.stdout}\n{res.stderr}")
    exe = None
    for line in res.stdout.splitlines():
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        if (
            msg.get("reason") == "compiler-artifact"
            and msg.get("target", {}).get("name") in ("avocet-codegen-mlir", "avocet_codegen_mlir")
            and msg.get("profile", {}).get("test")
            and msg.get("executable")
        ):
            exe = pathlib.Path(msg["executable"])
    if exe is None or not exe.is_file():
        raise RuntimeError("could not locate release test binary for avocet-codegen-mlir")
    return exe


def summarize_samples(values: list[float]) -> dict[str, float]:
    return {
        "median": round(statistics.median(values), 3),
        "min": round(min(values), 3),
        "max": round(max(values), 3),
    }


def measure_lowering_once(
    test_bin: pathlib.Path,
    repo_dir: pathlib.Path,
    *,
    warmup: int,
    repeats: int,
) -> dict[str, Any]:
    with tempfile.TemporaryDirectory(prefix="avocet_measure_") as tmp:
        out_json = pathlib.Path(tmp) / "measure.json"
        env = os.environ.copy()
        env["AVOCET_LOWERING_MEASURE_OUT"] = str(out_json)
        env["AVOCET_LOWERING_MEASURE_WARMUP"] = str(warmup)
        env["AVOCET_LOWERING_MEASURE_REPEATS"] = str(repeats)
        rc, stdout, stderr, _, peak_rss = run_with_peak_rss(
            [str(test_bin), BASELINE_TEST_FILTER, "--exact", "--nocapture"],
            cwd=repo_dir / "crates" / "avocet-codegen-mlir",
            env=env,
        )
        if rc != 0 or not out_json.is_file():
            raise RuntimeError(f"measure test failed (rc={rc}):\n{stdout}\n{stderr}")
        data = json.loads(out_json.read_text("utf-8"))
        data["peak_rss_bytes"] = peak_rss
        return data


def cmd_measure(args: argparse.Namespace) -> int:
    target_dir = (ROOT / "target").resolve()
    samples = args.samples
    warmup = args.warmup
    repeats = args.repeats

    if args.parent and args.candidate:
        wt_root = target_dir / "lowering-baseline" / "_measure_wt"
        wt_root.mkdir(parents=True, exist_ok=True)
        wt_a = wt_root / f"parent_{os.getpid()}"
        wt_b = wt_root / f"cand_{os.getpid()}"
        rev_a = run_cmd(["git", "rev-parse", "--verify", f"{args.parent}^{{commit}}"]).stdout.strip()
        rev_b = run_cmd(["git", "rev-parse", "--verify", f"{args.candidate}^{{commit}}"]).stdout.strip()
        try:
            run_cmd(["git", "worktree", "add", "--detach", str(wt_a), rev_a])
            run_cmd(["git", "worktree", "add", "--detach", str(wt_b), rev_b])
            bin_a = find_release_test_binary(wt_a, target_dir / "measure_parent")
            bin_b = find_release_test_binary(wt_b, target_dir / "measure_cand")
            runs_a = []
            runs_b = []
            for _ in range(samples):
                runs_a.append(measure_lowering_once(bin_a, wt_a, warmup=warmup, repeats=repeats))
                runs_b.append(measure_lowering_once(bin_b, wt_b, warmup=warmup, repeats=repeats))
            report = {
                "samples": samples,
                "warmup": warmup,
                "repeats": repeats,
                "parent": {
                    "commit": rev_a,
                    "input_count": runs_a[0]["input_count"],
                    "inspect_ms": summarize_samples([r["inspect_ms"] for r in runs_a]),
                    "wasm_ms": summarize_samples([r["wasm_ms"] for r in runs_a]),
                    "native_ms": summarize_samples([r["native_ms"] for r in runs_a]),
                    "total_ms": summarize_samples([r["total_ms"] for r in runs_a]),
                    "peak_rss_mib": summarize_samples([r["peak_rss_bytes"] / (1024 * 1024) for r in runs_a]),
                },
                "candidate": {
                    "commit": rev_b,
                    "input_count": runs_b[0]["input_count"],
                    "inspect_ms": summarize_samples([r["inspect_ms"] for r in runs_b]),
                    "wasm_ms": summarize_samples([r["wasm_ms"] for r in runs_b]),
                    "native_ms": summarize_samples([r["native_ms"] for r in runs_b]),
                    "total_ms": summarize_samples([r["total_ms"] for r in runs_b]),
                    "peak_rss_mib": summarize_samples([r["peak_rss_bytes"] / (1024 * 1024) for r in runs_b]),
                },
            }
            for metric in ("inspect_ms", "wasm_ms", "native_ms", "total_ms", "peak_rss_mib"):
                p_med = report["parent"][metric]["median"]
                c_med = report["candidate"][metric]["median"]
                pct = ((c_med - p_med) / p_med * 100.0) if p_med > 0 else 0.0
                report.setdefault("delta_pct", {})[metric] = round(pct, 2)
        finally:
            for wt in (wt_a, wt_b):
                run_cmd(["git", "worktree", "remove", "--force", str(wt)], check=False)
                shutil.rmtree(wt, ignore_errors=True)
    else:
        test_bin = find_release_test_binary(ROOT, target_dir)
        runs = [
            measure_lowering_once(test_bin, ROOT, warmup=warmup, repeats=repeats)
            for _ in range(samples)
        ]
        report = {
            "commit": git_info(ROOT)["commit"],
            "samples": samples,
            "warmup": warmup,
            "repeats": repeats,
            "input_count": runs[0]["input_count"],
            "inspect_ms": summarize_samples([r["inspect_ms"] for r in runs]),
            "wasm_ms": summarize_samples([r["wasm_ms"] for r in runs]),
            "native_ms": summarize_samples([r["native_ms"] for r in runs]),
            "total_ms": summarize_samples([r["total_ms"] for r in runs]),
            "peak_rss_mib": summarize_samples([r["peak_rss_bytes"] / (1024 * 1024) for r in runs]),
        }

    text = json.dumps(report, indent=2)
    if args.out:
        out_path = pathlib.Path(args.out)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(text + "\n", encoding="utf-8")
    print(text)
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="MLIR lower.rs refactoring baseline tool")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_rec = sub.add_parser("record", help="Record lowering baseline into an output directory")
    p_rec.add_argument("--commit", help="Git commit to build and record in a temporary worktree")
    p_rec.add_argument("--out", required=True, help="Output directory (e.g. target/lowering-baseline/<rev>)")
    p_rec.add_argument("--profile", choices=("debug", "release"), default="debug")
    p_rec.add_argument("--skip-workspaces", action="store_true")
    p_rec.add_argument("--allow-dirty", action="store_true")
    p_rec.set_defaults(func=cmd_record)

    p_cmp = sub.add_parser("compare", help="Compare two recorded baseline directories")
    p_cmp.add_argument("dir_a")
    p_cmp.add_argument("dir_b")
    p_cmp.set_defaults(func=cmd_compare)

    p_deps = sub.add_parser("deps", help="Check module dependencies, mutable field rules, and pub(super)")
    p_deps.set_defaults(func=cmd_deps)

    p_meas = sub.add_parser("measure", help="Measure MIR -> MLIR lowering time and Peak RSS")
    p_meas.add_argument("--parent", help="Parent commit for A/B alternating measurement")
    p_meas.add_argument("--candidate", help="Candidate commit for A/B alternating measurement")
    p_meas.add_argument("--samples", type=int, default=15)
    p_meas.add_argument("--warmup", type=int, default=2)
    p_meas.add_argument("--repeats", type=int, default=5)
    p_meas.add_argument("--out", help="Optional JSON output path")
    p_meas.set_defaults(func=cmd_measure)

    return parser


def main() -> int:
    parser = build_parser()
    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main())
