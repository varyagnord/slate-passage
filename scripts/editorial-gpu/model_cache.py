"""Cooperative Linux page-cache reads for Red. No CUDA, global drops or page locks."""

import ctypes
import http.client
import json
import mmap
import os
import re
import sys
import time
from pathlib import Path

MIB = 1 << 20
ROOT = Path.home() / "miro-art"
WINDOW = Path("/run/miro-art-window")
QWEN = Path("/opt/models/qwen4-atx-4.6")
GGUF = QWEN / "Qwen4-35B-A3B-ATX-24GB-4.6bpw.gguf"
VISION = QWEN / "mmproj-Qwen4-35B-A3B-BF16.gguf"
LIB = ctypes.CDLL(None, use_errno=True)


def layout(root):
    rev = root.name
    cache = root.parents[1] / ("z-bf16-" + rev)
    if not cache.exists():
        return root / "transformer"
    marker = cache / ".ready"
    if cache.is_symlink() or marker.is_symlink() or not marker.is_file():
        raise ValueError("Invalid BF16 cache")
    metadata = json.loads(marker.read_bytes())
    lock = Path(__file__).with_name("z-bf16.lock.json")
    if json.loads(lock.read_bytes()) != metadata:
        raise ValueError("Untrusted cache manifest")
    files = metadata["files"]
    # The upstream FP32 shards can be retired after verification. The
    # revision-pinned local manifest remains the source of truth.
    expected = set(files)
    actual = {f.name for f in cache.iterdir() if f.name != ".ready"}
    if (metadata["revision"] != rev or len(expected) != 5 or actual != expected
        or any(Path(name).name != name for name in expected)):
        raise ValueError("Unexpected BF16 snapshot")
    for name in expected:
        p = cache / name
        if (
            p.is_symlink()
            or not p.is_file()
            or p.stat().st_size != files[name][0]
            or p.stat().st_mtime_ns > marker.stat().st_mtime_ns
        ):
            raise ValueError("Incomplete BF16 cache")
    return cache


def resident(fd, size):
    if not size:
        return b""
    with mmap.mmap(fd, size, access=mmap.ACCESS_COPY) as region:
        ptr = ctypes.c_void_p(ctypes.addressof(ctypes.c_char.from_buffer(region)))
        vec = (ctypes.c_ubyte * ((size + mmap.PAGESIZE - 1) // mmap.PAGESIZE))()
        if LIB.mincore(ptr, ctypes.c_size_t(size), vec):
            raise OSError(ctypes.get_errno(), "mincore")
        return bytes(vec)


def available():
    return (
        int(Path("/proc/meminfo").read_text().split("MemAvailable:")[1].split()[0])
        // 1024
    )


def psi(resource):
    return float(
        Path("/proc/pressure", resource).read_text().split("avg10=")[1].split()[0]
    )


def swapout():
    return int(Path("/proc/vmstat").read_text().split("pswpout ")[1].split()[0])


def idle(ports=(11640, 11641)):
    for port in ports:
        conn = http.client.HTTPConnection("127.0.0.1", port, timeout=1)
        try:
            conn.request("GET", "/slots")
            response = conn.getresponse()
            slots = json.loads(response.read(1048576))
            if (
                response.status != 200
                or not isinstance(slots, list)
                or not slots
                or any(
                    not isinstance(s, dict) or s.get("is_processing") is not False
                    for s in slots
                )
            ):
                return False
        except (OSError, ValueError, http.client.HTTPException):
            return False
        finally:
            conn.close()
    return True


def stop_reason(background, before):
    if background and (WINDOW.exists() or (ROOT / "jobs/pending.json").exists()):
        return "generation"
    if available() < (8192 if background else 4096):
        return "memory"
    if psi("memory") > (0.5 if background else 5) or swapout() > before:
        return "pressure"
    if background and psi("io") > 55:
        return "disk"
    return None


def prime(files, limit_mib, speed, *, background=False, stop=None):
    """Bound reads, including the final short block. Stop promptly on competing work."""
    start = time.monotonic()
    read = hot = 0
    before = swapout()
    reason = "complete"
    next_probe = 0
    try:
        for path in files:
            with path.open("rb") as stream:
                fd = stream.fileno()
                size = os.fstat(fd).st_size
                mask = resident(fd, size)
                block = 8 * MIB
                for pos in range(0, size, block):
                    if stop and stop.is_set():
                        reason = "cancelled"
                        return
                    if background and time.monotonic() >= next_probe:
                        if not idle():
                            reason = "traffic"
                            return
                        next_probe = time.monotonic() + 3
                    if pos % (16 * MIB) == 0:
                        issue = stop_reason(background, before)
                        if issue:
                            reason = issue
                            return
                    length = min(block, size - pos)
                    if hot + read + length > limit_mib * MIB:
                        reason = "budget"
                        return
                    pages = mask[
                        pos // mmap.PAGESIZE : (pos + length + mmap.PAGESIZE - 1)
                        // mmap.PAGESIZE
                    ]
                    if pages.count(1) == len(pages):
                        hot += length
                        continue
                    if len(os.pread(fd, length, pos)) != length:
                        raise OSError("short prefetch")
                    if background:
                        # Give the first shards a second reference before loading
                        # the rest. No mlock, pages remain reclaimable by Linux.
                        with mmap.mmap(
                            fd, length, access=mmap.ACCESS_READ, offset=pos
                        ) as window:
                            window[:: mmap.PAGESIZE]
                    read += length
                    delay = read / (speed * MIB) - (time.monotonic() - start)
                    if delay > 0:
                        time.sleep(delay)
    except OSError:
        reason = "io_error"
    finally:
        print(
            "prefetch",
            reason,
            "MiB",
            read // MIB,
            "hot",
            hot // MIB,
            "seconds",
            round(time.monotonic() - start, 2),
            flush=True,
        )

    return reason == "complete" and read > 8192 * MIB


def release(files):
    """Only retire private model shards after the CUDA copy has completed."""
    for path in files:
        if path.suffix != ".safetensors" or path.is_symlink():
            continue
        try:
            with path.open("rb") as stream:
                os.posix_fadvise(stream.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
        except OSError:
            print("Private cache release unavailable", flush=True)


def weights(folder):
    return sorted(folder.glob("*.safetensors"))


def cached_mib(files):
    pages = 0
    for path in files:
        with path.open("rb") as f:
            pages += resident(f.fileno(), os.fstat(f.fileno()).st_size).count(1)
    return pages * mmap.PAGESIZE // MIB


def reserve_trial_cache(before):
    """Retire inactive Z encoder pages only if a trial cannot fit the Qwen read."""
    if not WINDOW.is_file() or (ROOT / "jobs/pending.json").exists() or stop_reason(False, before):
        return
    try:
        free = int(Path("/proc/meminfo").read_text().split("MemFree:")[1].split()[0]) // 1024
        targets = [GGUF, VISION]
        missing = sum((p.stat().st_size + MIB - 1) // MIB for p in targets) - cached_mib(targets)
        if free >= missing + 3328:
            return
        base = ROOT / "models/z"
        shards = [p for p in base.glob("*/text_encoder/*.safetensors")
                  if p.is_file() and p.resolve() == p and p.stat().st_uid == os.getuid()]
        if WINDOW.is_file() and not (ROOT / "jobs/pending.json").exists() and not stop_reason(False, before):
            release(shards)
    except (OSError, IndexError, ValueError):
        print("Skipping optional cache reservation", flush=True)


def background(limit):
    if limit not in (8192, 20480):
        raise ValueError("Unexpected budget")
    plan = next(
        p
        for p in json.loads((ROOT / "bin/models.lock.json").read_bytes())
        if p["profile"] == "z"
    )
    rev = plan["revision"]
    if not re.fullmatch("[0-9a-f]{40}", rev):
        raise ValueError("Unexpected revision")
    root = ROOT / "models/z" / rev
    transformer = layout(root)
    if (
        transformer == root / "transformer"
        or (root / ".ready").read_text().strip() != rev
    ):
        return
    files = (
        weights(root / "text_encoder") + weights(root / "vae") + weights(transformer)
    )
    # Do not keep re-reading evicted pages on an idle production server.
    hot = cached_mib(files)
    print("Z resident MiB", hot, flush=True)
    if hot >= min(limit * 9 // 10, 16000):
        return
    if available() < 26624 or psi("memory") > 0.5:
        limit = 8192
        if hot >= 7168:
            return
    # The kernel can reclaim the earliest encoder pages during a long scan.
    if prime(files, limit, 96, background=True):
        prime(files, 4096, 96, background=True)


if __name__ == "__main__":
    background(int(sys.argv[1]))
