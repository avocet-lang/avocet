#!/usr/bin/env python3
"""Compare stdlib-body cache reuse across two separately built Avocet compilers.

The modified compiler must change sum_i64's reduction initial value from 0 to 1.
Run only with disposable compilers; copies are padded to the same size and mtime.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--baseline', type=Path, required=True)
    parser.add_argument('--modified', type=Path, required=True)
    parser.add_argument('--runtime', type=Path, required=True)
    parser.add_argument('--work-dir', type=Path, required=True, help='new disposable directory')
    args = parser.parse_args()
    case = args.work_dir.resolve()
    case.mkdir(parents=True, exist_ok=False)
    executable_suffix = '.exe' if os.name == 'nt' else ''
    compiler = case / ('compiler' + executable_suffix)
    binaries = [args.baseline.read_bytes(), args.modified.read_bytes()]
    size = max(map(len, binaries))
    timestamp_ns = 1_700_000_000_000_000_000
    env = os.environ.copy()
    env['AVOCET_RT_DIR'] = str(args.runtime.resolve())
    env.pop('CARGO_TARGET_DIR', None)
    log = {'binaries': [{'sha256': hashlib.sha256(b).hexdigest(), 'size': len(b)} for b in binaries], 'runs': []}

    def activate(index):
        data = binaries[index]
        compiler.write_bytes(data + bytes(size - len(data)))
        os.utime(compiler, ns=(timestamp_ns, timestamp_ns))
        stat = compiler.stat()
        if (stat.st_size, stat.st_mtime_ns) != (size, timestamp_ns):
            raise RuntimeError('cannot equalize compiler size and modification time')
        log['runs'].append({'compiler': index, 'padded_size': stat.st_size, 'mtime_ns': stat.st_mtime_ns})

    def run(command):
        command = list(map(str, command))
        result = subprocess.run(command, cwd=case, env=env, text=True, encoding='utf-8', errors='replace', capture_output=True)
        log['runs'].append({'args': command, 'exit': result.returncode, 'stdout': result.stdout, 'stderr': result.stderr})
        print(' '.join(command), 'exit', result.returncode, result.stdout.strip(), result.stderr.strip(), flush=True)
        if result.returncode:
            raise RuntimeError('command failed')
        return result.stdout + result.stderr

    try:
        for profile in ('debug', 'release'):
            workspace = case / profile
            (workspace / 'src').mkdir(parents=True)
            (workspace / 'Avocet.toml').write_text('[package]\nname = "app"\nversion = "0.1.0"\n', encoding='utf-8')
            (workspace / 'src/main.avo').write_text(
                'use std.par\npub fn main() { println("{par.sum_i64([1, 2, 3])}") }\n', encoding='utf-8')
            executable = case / (profile + executable_suffix)
            flags = ['--release'] if profile == 'release' else []
            build = [compiler, 'build', '--manifest-path', workspace / 'Avocet.toml', *flags, '-o', executable]
            activate(0)
            run(build)
            if run([executable]).strip() != '6':
                raise RuntimeError('baseline returned an unexpected result')
            if 'Reused cached' not in run(build):
                raise RuntimeError('baseline workspace cache did not hit')
            activate(1)
            changed = run(build)
            if 'Reused cached' in changed or run([executable]).strip() != '7':
                raise RuntimeError('modified stdlib body was not applied')
            marker = 'llvm-cache=' if profile == 'release' else 'cranelift-cache='
            if marker not in changed or (profile == 'release' and 'LLVM -O3:' not in changed):
                raise RuntimeError(f'{profile} object cache or LLVM backend was not observed')
            counts = re.search(re.escape(marker) + r'(\d+)/(\d+)', changed)
            if not counts or not 0 < int(counts[1]) < int(counts[2]):
                raise RuntimeError(f'{profile} did not both reuse and rebuild cached objects: {changed}')
            print(f'{profile}: workspace and object cache correctness verified', flush=True)

        workspace = case / 'unused'
        (workspace / 'src').mkdir(parents=True)
        (workspace / 'Avocet.toml').write_text('[package]\nname = "unused"\nversion = "0.1.0"\n', encoding='utf-8')
        (workspace / 'src/main.avo').write_text('use helper\npub fn main() { println("{helper.value()}") }\n', encoding='utf-8')
        (workspace / 'src/helper.avo').write_text('pub fn value() -> i64 { return 6 }\n', encoding='utf-8')
        for profile in ('debug', 'release'):
            flags = ['--release'] if profile == 'release' else []
            run([compiler, 'build', '--manifest-path', workspace / 'Avocet.toml', *flags])
            folder = 'llvm-objects' if profile == 'release' else 'cranelift-objects'
            cache = workspace / 'target' / profile / folder
            names = sorted(p.name for p in cache.iterdir())
            log['runs'].append({'profile': profile, 'object_cache_files': names})
            if not names or any('std.' in name for name in names):
                raise RuntimeError(f'{profile}: unexpected std module objects: {names}')
            print(f'{profile}: no unused std modules in object cache: {names}', flush=True)
    finally:
        (case / 'results.json').write_text(json.dumps(log, ensure_ascii=False, indent=2), encoding='utf-8')


if __name__ == '__main__':
    main()
