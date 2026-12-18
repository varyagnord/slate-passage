"""One bounded GPU lease, with a single writer to the private spool."""
from concurrent.futures import ThreadPoolExecutor
from threading import Event
import gc
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import model_cache as cache
import cover
import edit_bench
from hot_weights import Weights

RELAY = "/usr/local/lib/miro-art-relay.py"
ROOT = Path.home() / "miro-art"
KEY = re.compile("[0-9a-f]{32}")


def relay(*args):
    result = subprocess.run(["/usr/bin/python3", "-IB", RELAY, *args],
                            check=True, stdout=subprocess.PIPE, timeout=180, text=True)
    job = result.stdout.strip()
    if job and not KEY.fullmatch(job):
        raise ValueError("Invalid relay output")
    return job


def kind(key):
    if not KEY.fullmatch(key):
        raise ValueError("Invalid lease")
    info = json.loads((ROOT/"jobs/pending.json").read_bytes())
    if info["key"] != key or time.time()-info["start"] > 900:
        raise ValueError("Stale lease")
    edit = bool(info.get("edit"))
    if edit != (ROOT/"jobs"/(key+".avif")).is_file():
        raise ValueError("Lease mismatch")
    return edit


def policy():
    path = HERE/"residency.json"
    values = json.loads(path.read_bytes()) if path.exists() else {}
    caps = {"idle": (180, 600), "busy": (600, 600), "window": (1200, 1200)}
    if values.keys()-caps.keys():
        raise ValueError("Unknown window option")
    for k,(default,limit) in caps.items():
        v = values.setdefault(k, default)
        if type(v) != int or not 0 <= v <= limit:
            raise ValueError("Invalid window option")
    return values


def available(before):
    return (cache.WINDOW.exists() and cache.swapout() == before and cache.available() >= 8192
            and cache.psi("memory") < 0.5 and cache.idle((11641,)))


def reheat(stop, before):
    # Reclaimable pages only. Keep at least 6 GiB free even during a long idle lease.
    with cache.GGUF.open("rb") as f:
        fd = f.fileno()
        size = os.fstat(fd).st_size
        pages = cache.resident(fd, size)
        stride = 8 * cache.MIB
        for offset in range(0, size, stride):
            if stop.is_set():
                break
            if offset % (64 * cache.MIB) == 0:
                free = int(Path("/proc/meminfo").read_text().split("MemFree:")[1].split()[0])
                if free < 6272 * 1024 or cache.stop_reason(False, before):
                    break
            length = min(stride, size-offset)
            idx = offset // os.sysconf("SC_PAGE_SIZE")
            count = length // os.sysconf("SC_PAGE_SIZE")
            if pages[idx:idx+count].count(1) < count:
                if len(os.pread(fd,length,offset)) != length:
                    break
                stop.wait(0.015)


def next_job(end, seconds, steps, before):
    deadline = min(end, time.monotonic()+seconds)
    stop = Event()
    with ThreadPoolExecutor(max_workers=1) as pool:
        warming = None
        try:
            while time.monotonic() < deadline and available(before):
                job = relay("next", str(steps))
                if job:
                    return job
                if warming is None:
                    warming = pool.submit(reheat,stop,before)
                time.sleep(5)
        finally:
            stop.set()
            if warming:
                try:
                    warming.result()
                except OSError:
                    print("Optional Qwen warming unavailable", flush=True)
    return None


def main():
    key = sys.argv[1]
    edit = kind(key)
    options = policy()
    if sys.argv[2:] == ["--check"]:
        if edit:
            edit_bench.run(Weights())
        else:
            cover.main()
        return
    if not cache.WINDOW.exists():
        raise RuntimeError("Missing GPU window")
    group = Path("/sys/fs/cgroup") / Path("/proc/self/cgroup").read_text().strip().split("::")[-1].lstrip("/")
    if (group/"memory.swap.max").read_text().strip() != "0":
        raise RuntimeError("Worker must not swap")
    before = cache.swapout()
    deadline = time.monotonic()+options["window"]
    if len(sys.argv) == 3:
        deadline = min(deadline, float(sys.argv[2]))
    # llama-server on this slot has stopped. Retire only its file-backed pages.
    with cache.GGUF.open("rb") as f:
        os.posix_fadvise(f.fileno(),0,0,os.POSIX_FADV_DONTNEED)
    hot = Weights() if edit else {}
    count = 0
    while key:
        if kind(key) != edit:
            # CUDA context and all references disappear on exec. Keep the systemd lease.
            os.execv(sys.executable,[sys.executable,"-IBu",__file__,key,str(deadline)])
        sys.argv = [__file__, key]
        if edit:
            edit_bench.run(hot)
            steps = hot.profile[1]["profile"]["steps"]
        else:
            cover.main(hot)
            steps = 0
        count += 1
        gc.collect()
        import torch
        torch.cuda.empty_cache()
        relay("deliver")
        seconds = options["busy" if count >= 3 else "idle"]
        key = next_job(deadline, seconds, steps, before)


if __name__ == "__main__":
    main()
