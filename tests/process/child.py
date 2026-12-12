"""Cross-platform child for the subprocess E2E tests."""

import os
from pathlib import Path
import signal
import sys
import time

mode, *args = sys.argv[1:]
if mode == "capture":
    assert args == ["two words", '"*;$HOME"', "한글"]
    sys.stdout.buffer.write(b"A" * 131072)
    sys.stdout.flush()
    sys.stderr.buffer.write(b"B" * 131072)
    sys.stderr.flush()
    sys.stdout.buffer.write(sys.stdin.buffer.read())
    sys.exit(7)
if mode == "pipeline":
    assert args == ["piped line"]
    assert not sys.stdin.buffer.read()
    sys.stdout.buffer.write(b"ok")
elif mode == "signal":
    os.kill(os.getpid(), signal.SIGTERM)
elif mode in ("wait", "overflow"):
    pid_file = Path(args[0])
    temporary = pid_file.with_suffix(".tmp")
    temporary.write_text(str(os.getpid()), encoding="ascii")
    temporary.replace(pid_file)
    if mode == "overflow":
        sys.stderr.buffer.write(b"!" * 65536)
        sys.stderr.flush()
    time.sleep(30)
elif mode == "gone":
    pid = int(Path(args[0]).read_text(encoding="ascii"))
    if os.name == "nt":
        import ctypes
        from ctypes import wintypes

        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        open_process = kernel32.OpenProcess
        open_process.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        open_process.restype = wintypes.HANDLE
        process = open_process(0x100000, False, pid)  # SYNCHRONIZE
        if process:
            kernel32.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
            kernel32.WaitForSingleObject.restype = wintypes.DWORD
            kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
            try:
                assert kernel32.WaitForSingleObject(process, 0) == 0, pid
            finally:
                kernel32.CloseHandle(process)
        else:
            assert ctypes.get_last_error() == 87, pid  # ERROR_INVALID_PARAMETER
    else:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            pass
        else:
            raise AssertionError(f"subprocess {pid} was not reaped")
