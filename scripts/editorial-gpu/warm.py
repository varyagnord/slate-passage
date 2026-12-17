"""Protect hot, already resident Qwen regions during the GPU window."""

import ctypes
import mmap
import os
import subprocess
import sys
import time
from pathlib import Path


def available():
    return (
        int(Path("/proc/meminfo").read_text().split("MemAvailable:")[1].split()[0])
        * 1024
    )


def protect(max_chunks=None):
    libc = ctypes.CDLL(None, use_errno=True)
    root = Path("/opt/models/qwen4-atx-4.6")
    held = []
    chunk = 128 << 20
    # Never fault cold regions into RAM. Release automatically at program exit.
    for name in [
        "Qwen4-35B-A3B-ATX-24GB-4.6bpw.gguf",
        "mmproj-Qwen4-35B-A3B-BF16.gguf",
    ]:
        with (root / name).open("rb") as f:
            length = os.fstat(f.fileno()).st_size
            for offset in range(0, length, chunk):
                if available() < 8 << 30 or (
                    max_chunks is not None and len(held) >= max_chunks
                ):
                    return held
                n = min(chunk, length - offset)
                region = mmap.mmap(
                    f.fileno(), n, access=mmap.ACCESS_READ, offset=offset
                )
                ptr = ctypes.c_void_p()
                length_out = ctypes.c_ssize_t()
                ctypes.pythonapi.PyObject_AsReadBuffer(
                    ctypes.py_object(region),
                    ctypes.byref(ptr),
                    ctypes.byref(length_out),
                )
                if length_out.value != n:
                    raise RuntimeError("Unexpected mapping size")
                mask = (ctypes.c_ubyte * ((n + mmap.PAGESIZE - 1) // mmap.PAGESIZE))()
                if (
                    not libc.mincore(ptr, n, mask)
                    and bytes(mask).count(1) == len(mask)
                    and not libc.mlock(ptr, n)
                ):
                    held.append(region)
                else:
                    region.close()
    return held


if __name__ == "__main__":
    # Leave room for 19 BF16 blocks staged in pinned host memory.
    profile = sys.argv[-1]
    chunks = 112 if profile in ("edit16", "suite16") else None
    # Generation streams cached Z weights and refreshes Qwen during rendering.
    # A full GGUF lock here drove the SATA host into swap.
    held = protect(chunks) if profile.startswith(("edit", "suite")) else []
    print("Protected MiB", sum(map(len, held)) >> 20, flush=True)
    with subprocess.Popen(sys.argv[1:]) as child:
        while child.poll() is None:
            if held and available() < 4 << 30:
                print("Low memory, releasing cache guard", flush=True)
                held.clear()
            time.sleep(0.5)
        sys.exit(child.returncode)
