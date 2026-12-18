"""Offline Qwen Edit 2511 benchmark for Red. Fixed 1280x720, 40 steps, CFG 4."""

import gc
import hashlib
import json
import re
import os
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, contextmanager
from pathlib import Path

os.environ.update(
    CUDA_VISIBLE_DEVICES="0",
    HF_HUB_OFFLINE="1",
    TRANSFORMERS_OFFLINE="1",
    USE_HUB_KERNELS="NO",
    HF_HUB_DISABLE_PROGRESS_BARS="1",
)
root = Path.home() / "miro-art"


def touch(fd, offset, length):
    while length:
        data = os.pread(fd, min(length, 1 << 20), offset)
        if not data:
            raise OSError("unexpected end of shard")
        length -= len(data)
        offset += len(data)


@contextmanager
def ahead(path, start=0, stop=None):
    """Read up to 192 MiB ahead, waiting for outstanding reads before close."""
    with open(path, "rb") as stream, ThreadPoolExecutor(max_workers=3) as pool:
        fd = stream.fileno()
        size = min(stop or path.stat().st_size, path.stat().st_size)
        end = start
        jobs = []

        def advance(pos):
            nonlocal end
            while jobs and jobs[0].done():
                jobs.pop(0).result()
            while end < min(size, pos + (192 << 20)) and len(jobs) < 24:
                block = min(size - end, 8 << 20)
                jobs.append(pool.submit(touch, fd, end, block))
                end += block

        advance(start)
        yield advance
        for job in jobs:
            job.result()


def read_prompt(src, limit_bytes=2097152):
    brief = src.with_suffix(".txt")
    for item, limit in ((src, limit_bytes), (brief, 4096)):
        if (
            item.is_symlink()
            or not item.is_file()
            or not 1 <= item.stat().st_size <= limit
        ):
            raise ValueError("Invalid input")
    prompt = brief.read_text(encoding="utf-8").strip()
    if not 8 <= len(prompt) <= 900 or not prompt.isprintable():
        raise ValueError("Expected one line")
    return prompt


def suite_inputs(home, *, text_only=False):
    folder = home / ("jobs/edit-text" if text_only else "jobs/edit-suite")
    if folder.is_symlink() or not folder.is_dir():
        raise ValueError("Invalid suite")
    rows = []
    for i in range(13, 17) if text_only else range(1, 13):
        src = folder / f"{i:02}.avif"
        rows.append((src, read_prompt(src)))
    extra = home / "jobs/edit-text"
    if not text_only and (extra.exists() or extra.is_symlink()):
        rows.extend(suite_inputs(home, text_only=True))
    return rows


def signature(revision, inputs):
    identity = hashlib.sha256(revision.encode())
    for src, prompt in inputs:
        identity.update(hashlib.sha256(src.read_bytes()).digest())
        identity.update(hashlib.sha256(prompt.encode()).digest())
    return identity.hexdigest()


def condition_files(home, revision, inputs, check_only):
    first = home / "results/suite8"
    done = (first / ".complete").read_text()
    if done == signature(revision, inputs):
        groups = [(first, len(inputs))]
    elif len(inputs) == 16 and done == signature(revision, inputs[:12]):
        # A text block was supplied after the first twelve were already running.
        # Complete INT8 before importing torch or allocating the BF16 model.
        second = home / "results/text8"
        if not second.exists() and not check_only:
            subprocess.run([sys.executable, "-IBu", __file__, "text8"], check=True)
        if (second / ".complete").read_text() != signature(revision, inputs[12:]):
            raise ValueError("Text inputs changed between profiles")
        groups = [(first, 12), (second, 4)]
    else:
        raise ValueError("Inputs changed between profiles")
    files = [
        folder / f"condition-{i}.safetensors" for folder, n in groups for i in range(n)
    ]
    if any(f.parent.is_symlink() or f.is_symlink() or not f.is_file() for f in files):
        raise ValueError("Missing or unsafe conditioning file")
    return files


def validate(home, argv, source=None, profile=None):
    if (
        not argv
        or argv[0] not in ("edit8", "edit16")
        or argv[1:] not in ([], ["--check"])
    ):
        raise ValueError("Expected edit8 or edit16")
    task = argv[0]
    out = home / "results" / (profile or task)
    src = source or home / "jobs" / (task + ".avif")
    prompt = read_prompt(src, 4194304 if profile and re.fullmatch("[0-9a-f]{32}",profile) else 2097152)
    if out.exists() or out.is_symlink():
        raise ValueError("Result directory already exists")
    plan = next(
        m
        for m in json.loads((home / "bin/models.lock.json").read_bytes())
        if m["profile"] == "edit"
    )
    path = home / "models/edit" / plan["revision"]
    if (path / ".ready").read_text().strip() != plan["revision"] or not (
        home / "models/.runtime"
    ).is_file():
        raise RuntimeError("Incomplete offline model")
    return out, src, prompt, path


def run(hot=None):
    from PIL import Image, ImageStat

    trial = re.fullmatch(
        r"trial-(current|convrot|fast|export|packed)-(4|8|40)-([a-z0-9]{1,24})", sys.argv[1]
    ) if len(sys.argv) > 1 else None
    suite = sys.argv[1:2] in (["suite8"], ["suite16"], ["text8"])
    api = bool(re.fullmatch("[0-9a-f]{32}",sys.argv[1]))
    lightning = sys.argv[1] in ("light4", "light8")
    steps = int(sys.argv[1][-1]) if lightning else 40
    if trial:
        if sys.argv[2:] not in ([], ["--check"]):
            raise ValueError("Invalid trial")
        steps = int(trial[2])
        lightning = steps != 40
        if steps == 4 and trial[1] not in ("packed", "export"):
            raise ValueError("Invalid trial profile")
    repeat = bool(trial and trial[3].startswith(("audit", "plain")))
    strict = repeat and trial[3].startswith("audit")
    if strict:
        os.environ["CUBLAS_WORKSPACE_CONFIG"] = ":4096:8"
    job_file_editorial = api and (root/"jobs"/(sys.argv[1]+".editorial")).is_file()
    refs = []
    preserve = None
    if api:
        job = root / "jobs" / sys.argv[1]
        if job.with_suffix(".settings").exists():
            steps = int(job.with_suffix(".settings").read_text())
            if steps not in (4,8,40):
                raise ValueError("Invalid step profile")
            lightning = steps != 40
            for suffix in [".ref1",".ref2",".alpha"]:
                file=job.with_suffix(suffix)
                if file.exists():
                    with Image.open(file, formats=["PNG"]) as image:
                        if image.size != (1280,720):
                            raise ValueError("Invalid reference")
                        if suffix == ".alpha":
                            preserve=image.convert("L")
                        else:
                            refs.append(image.convert("RGB"))
    passes = 1 if lightning else 2
    if lightning:
        task = sys.argv[1]
        adapter = root / f"models/lightning/Qwen-Image-Edit-2511-Lightning-{steps}steps-V1.0-bf16.safetensors"
    if trial:
        task = sys.argv[1]
        indices = list(range(1, 17))
        manifest = json.loads((root / "bin/edit-cases.json").read_bytes())
        if len(manifest) != 16:
            raise ValueError("Invalid trial size")
        inputs = []
        fixtures = root / "experiments/edit-cases"
        if trial[1] in ("convrot", "fast"):
            fixtures = root / "experiments/convrot/cases"
        for i, row in enumerate(manifest, 1):
            source = fixtures / f"{i:02}.avif"
            if (row["id"] != i or row["seed"] != 415+i or source.is_symlink()
                    or source.stat().st_size > 2097152
                    or hashlib.sha256(source.read_bytes()).hexdigest() != row["sha256"]):
                raise ValueError("Invalid trial fixtures")
            inputs.append((source, row["instruction"]))
        plan = json.loads((root / "bin/models.lock.json").read_bytes())
        rev = next(m["revision"] for m in plan if m["profile"] == "edit")
        path = root / "models/edit" / rev
        out = root / "results" / task
        if (not re.fullmatch("[a-f0-9]{40}", rev)
                or (path / ".ready").read_text().strip() != rev
                or not (root / "models/.runtime").is_file()
                or out.is_symlink() or out.exists()):
            raise ValueError("Missing model or duplicate trial")
    elif lightning and not api:
        indices = [1,4,8,13,14,16]
        sources = [root / f"experiments/cases/{i:02}.avif" for i in indices]
        inputs = [(src, read_prompt(src)) for src in sources]
        out,_,_,path = validate(root,["edit8",*sys.argv[2:]],sources[0],task)
    elif api:
        task=sys.argv[1]
        out,src,prompt,path=validate(root,["edit8",*sys.argv[2:]],root/"jobs"/(task+".avif"),task)
        inputs=[(src,prompt)]
    elif suite:
        task = sys.argv[1]
        inputs = suite_inputs(root, text_only=task == "text8")
        out, _, _, path = validate(
            root,
            ["edit16" if task == "suite16" else "edit8", *sys.argv[2:]],
            inputs[0][0],
            task,
        )
    else:
        out, src, prompt, path = validate(root, sys.argv[1:])
        inputs = [(src, prompt)]
    cases = []
    digest = signature(path.name, inputs)
    offset = 12 if sys.argv[1] == "text8" else 0
    for src, prompt in inputs:
        with Image.open(src, formats=["AVIF","PNG"]) as original:
            if original.size != (1280, 720) or original.n_frames != 1:
                raise ValueError("Expected a single 1280x720 AVIF")
            cases.append((original.convert("RGB"), prompt))
    reuse = suite and task == "suite16"
    if reuse:
        cached = condition_files(root, path.name, inputs, sys.argv[-1] == "--check")
    candidate = None
    snapshot = None
    exporting = trial and trial[1] == "export"
    lock_path = root / "bin" / f"edit-int8-{steps}.sha256"
    if hot is not None:
        if not api:
            raise ValueError("Invalid resident job")
        lock_path = Path(__file__).parent / lock_path.name
    selected = api and (hot is not None or lock_path.is_file())
    if exporting or selected or (trial and trial[1] == "packed"):
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        import edit_int8
        destination = edit_int8.folder(root, steps)
        metadata = edit_int8.profile(path, steps)
        if exporting:
            if destination.exists() or destination.with_suffix(".building").exists():
                raise FileExistsError(destination)
            if lightning and edit_int8.digest(adapter) != metadata["adapter"]:
                raise ValueError("Unexpected adapter checksum")
        else:
            if trial:
                lock_path = Path(__file__).parent / lock_path.name
            try:
                snapshot = edit_int8.select(destination, metadata, lock_path)
            except (OSError, ValueError, KeyError, TypeError):
                if not api or hot is not None:
                    raise
                print("INT8 snapshot unavailable, using original weights", flush=True)
    if lightning and not snapshot and adapter.stat().st_size != 849608296:
        raise ValueError("Missing adapter")
    if trial and trial[1] in ("convrot", "fast"):
        sys.path.insert(0, str(Path(__file__).resolve().parent))
        import convrot
        candidate = convrot.checkpoint(root)
    if sys.argv[-1] == "--check":
        sys.exit(0)
    out.mkdir(mode=0o700)
    int8 = bool(trial) or api or lightning or sys.argv[1] in ("edit8", "suite8", "text8")
    start = time.monotonic()

    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from model_cache import stop_reason, swapout

    warmed = set()
    if trial:
        import resource
        import model_cache
        group = Path("/sys/fs/cgroup") / Path("/proc/self/cgroup").read_text().strip().split("::")[-1].lstrip("/")
        if (group / "memory.swap.max").read_text().strip() != "0":
            raise RuntimeError("Run trials with MemorySwapMax=0")
        swap_start = swapout()
        if not model_cache.WINDOW.is_file() or model_cache.available() < 12288:
            raise RuntimeError("Missing exclusive GPU window or insufficient headroom")
        if candidate and trial[1] == "fast":
            # Optional locally extracted distribution headers for Triton's Python helper.
            inc = Path(__file__).resolve().parent / "headers/usr/include"
            if inc.is_dir():
                os.environ["C_INCLUDE_PATH"] = os.pathsep.join(
                    [str(inc / f"python{sys.version_info.major}.{sys.version_info.minor}"), str(inc)]
                )
        if subprocess.run(["systemctl", "is-active", "qwen4-red@0"],
                          capture_output=True, timeout=4).stdout.strip() == b"inactive":
            with model_cache.GGUF.open("rb") as f:
                os.posix_fadvise(f.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
        if candidate and trial[3].startswith("warm"):
            # Measure preparation separately, keeping its cost in the end-to-end clock.
            files = model_cache.weights(path / "text_encoder")
            free = int(Path("/proc/meminfo").read_text().split("MemFree:")[1].split()[0]) // 1024
            budget = min(free - 6144, model_cache.available() - 12288, 16384)
            if budget < 4096:
                raise RuntimeError("Not enough physical memory for the warm trial")
            model_cache.prime(files, budget, 240)
            if swapout() != swap_start:
                model_cache.release(files)
                raise RuntimeError("Swap activity during warmup")
            prewarm_seconds = round(time.monotonic() - start, 3)
            (out / "prewarm.json").write_text(json.dumps({
                "seconds": prewarm_seconds, "budget_mib": budget,
                "resident_mib": model_cache.cached_mib(files),
            }))
            print("encoder prewarm seconds", prewarm_seconds, flush=True)
        model_files = [candidate] if candidate else model_cache.weights(
            destination if snapshot else path / "transformer")
        for file in model_cache.weights(path / "text_encoder") + model_files:
            resident_mib = model_cache.cached_mib([file])
            print(file.name, "resident MiB", resident_mib, flush=True)
            if resident_mib >= file.stat().st_size >> 20:
                warmed.add(file)

    # Overlap the first encoder read with importing the CUDA runtime. Limit the
    # working set to one shard and keep all reads inside our service cgroup.
    def preheat():
        before = swapout()
        if candidate:
            # Sequential read-ahead, bounded by the encoder size. Do not block
            # model construction on a 4 GiB synchronous warmup.
            with ThreadPoolExecutor(max_workers=3) as pool:
                from model_cache import weights
                for file in weights(path / "text_encoder"):
                    if file in warmed:
                        continue
                    with file.open("rb") as f:
                        size = file.stat().st_size
                        for begin in range(0, size, 96 << 20):
                            free = int(Path("/proc/meminfo").read_text().split("MemFree:")[1].split()[0])
                            if free < 4096 * 1024 or stop_reason(False, before):
                                return
                            jobs = [pool.submit(touch, f.fileno(), pos, min(size-pos, 8 << 20))
                                    for pos in range(begin, min(begin+(96 << 20), size), 8 << 20)]
                            for job in jobs:
                                job.result()
            return
        first = next(iter(sorted((path / "text_encoder").glob("*.safetensors"))))
        with first.open("rb") as f, ThreadPoolExecutor(max_workers=3) as pool:
            size = min(first.stat().st_size, 4096 << 20)
            for offset in range(0, size, 96 << 20):
                if stop_reason(False, before):
                    return
                group = [
                    pool.submit(touch, f.fileno(), i, min(size - i, 8 << 20))
                    for i in range(offset, min(offset + (96 << 20), size), 8 << 20)
                ]
                for job in group:
                    job.result()

    warm = hot is not None and hot.net is not None
    preloader = ThreadPoolExecutor(max_workers=1)
    first_read = preloader.submit(lambda: None if reuse or warm else preheat())
    import numpy as np
    import torch
    if strict:
        torch.manual_seed(416)
        np.random.seed(416)
        torch.backends.cudnn.benchmark = False
        torch.backends.cudnn.deterministic = True
        torch.use_deterministic_algorithms(True, warn_only=True)
    from accelerate import init_empty_weights
    from diffusers import QwenImageEditPlusPipeline, QwenImageTransformer2DModel
    from diffusers.pipelines.qwenimage.pipeline_qwenimage_edit_plus import (
        CONDITION_IMAGE_SIZE,
        calculate_dimensions,
    )
    from safetensors import safe_open
    from torch import nn
    from transformers import Qwen2_5_VLForConditionalGeneration

    device = torch.device("cuda:0")
    dtype = torch.bfloat16
    if (
        "3090" not in torch.cuda.get_device_name(0)
        or (not warm and torch.cuda.mem_get_info()[0] < 21 * 2**30)
    ):
        raise RuntimeError("GPU0 unavailable")
    stats = {}
    trace = None
    if repeat:
        from trial_trace import TrialTrace
        trace = TrialTrace(out)
        cases.append(cases[6])
        indices.append(7)
    if trial:
        print(torch.__version__, torch.version.cuda, torch.cuda.get_device_name(), flush=True)


    def mark(label):
        torch.cuda.synchronize()
        stats[label] = [
            round(time.monotonic() - start, 3),
            torch.cuda.memory_allocated() >> 20,
            torch.cuda.max_memory_allocated() >> 20,
            torch.cuda.max_memory_reserved() >> 20,
        ]
        if trial:
            metrics = dict(worker_swap=int((group / "memory.swap.current").read_text()), t=stats[label][0], stage=label, rss_kib=resource.getrusage(resource.RUSAGE_SELF).ru_maxrss,
                available=model_cache.available(), psi=model_cache.psi("memory"), swap=swapout()-swap_start,
                read_bytes=int(Path("/proc/self/io").read_text().split("read_bytes: ")[1].split()[0]))
            with (out / "metrics.jsonl").open("a") as log:
                print(json.dumps(metrics), file=log)
            # The worker must not be swappable. A host-wide counter includes
            # unrelated services; stop at 1 MiB host writes or low headroom.
            if metrics["swap"] * os.sysconf("SC_PAGE_SIZE") >= 1 << 20 or metrics["available"] < 8192:
                raise RuntimeError("Memory pressure, stopping trial")
        print(label, stats[label], flush=True)
        (out / "stats.json").write_text(json.dumps(stats))

    from diffusers.pipelines.qwenimage.pipeline_qwenimage_edit_plus import (
        calculate_shift,
    )

    def warm_qwen():
        before = swapout()
        if trial and (trial[3].startswith("auditguard") or exporting or snapshot):
            model_cache.reserve_trial_cache(before)
        # Keep read-ahead bounded; never write into or change the shared Qwen model.
        modelroot = Path("/opt/models/qwen4-atx-4.6")
        files = [
            modelroot / "Qwen4-35B-A3B-ATX-24GB-4.6bpw.gguf",
            modelroot / "mmproj-Qwen4-35B-A3B-BF16.gguf",
        ]
        t = time.monotonic()
        size = 0
        for f in files:
            length = f.stat().st_size
            with f.open("rb") as stream, ThreadPoolExecutor(max_workers=3) as pool:
                for start in range(0, length, 96 << 20):
                    mem = int(
                        Path("/proc/meminfo")
                        .read_text()
                        .split("MemAvailable:")[1]
                        .split()[0]
                    )
                    if trial and int(Path("/proc/meminfo").read_text().split("MemFree:")[1].split()[0]) < 3072 * 1024:
                        print("Low free memory, stopping prefetch", flush=True)
                        return
                    if mem < 5 * 1024 * 1024 or stop_reason(False, before):
                        print("prefetch paused", size, flush=True)
                        return
                    tasks = [
                        pool.submit(touch, stream.fileno(), i, min(length - i, 8 << 20))
                        for i in range(start, min(length, start + (96 << 20)), 8 << 20)
                    ]
                    for v in tasks:
                        v.result()
                    size += min(length - start, 96 << 20)
        print("qwen page warm seconds", round(time.monotonic() - t, 2), flush=True)

    class Packed(nn.Module):
        @classmethod
        def empty(cls, layer):
            obj = cls.__new__(cls)
            nn.Module.__init__(obj)
            obj.shape = layer.weight.shape
            groups = layer.weight.numel() // 128
            obj.register_buffer("weight", torch.empty(groups, 128, dtype=torch.int8, device="meta"))
            obj.register_buffer("scale", torch.empty(groups, 1, dtype=dtype, device="meta"))
            obj.bias = layer.bias
            return obj

        def __init__(self, layer):
            super().__init__()
            self.shape = layer.weight.shape
            w = layer.weight.view(-1, 128).float()
            scale = (w.abs().amax(dim=1, keepdim=True) / 127).clamp_min(1e-12)
            self.weight = (w / scale).round().to(torch.int8)
            self.scale = scale.to(dtype)
            self.bias = layer.bias

        def forward(self, x):
            return nn.functional.linear(
                x, (self.weight * self.scale).view(self.shape), self.bias
            )

    class Staged(nn.Module):
        def __init__(self, layer):
            super().__init__()
            self.weight = layer.weight.detach()
            if not self.weight.is_pinned():
                raise RuntimeError("Missing pinned buffer")
            self.bias = layer.bias
            self.resident = None

        def forward(self, x):
            if self.resident is None:
                raise RuntimeError("Missing prefetch")
            resident, self.resident = self.resident, None
            resident.record_stream(torch.cuda.current_stream())
            return nn.functional.linear(x, resident, self.bias)

    def pipeline_transfers(net):
        # One block ahead, with the old buffer retained until its GPU work completes.
        copy = torch.cuda.Stream()
        ready = {}
        groups = {
            i: [m for m in block.modules() if isinstance(m, Staged)]
            for i, block in enumerate(net.transformer_blocks)
        }

        def before(i):
            def hook(module, inputs):
                if i in ready:
                    torch.cuda.current_stream().wait_event(ready.pop(i))
                group = groups.get(i + 1)
                if group:
                    torch.cuda.current_stream().synchronize()
                    with torch.cuda.stream(copy):
                        for m in group:
                            m.resident = m.weight.to(device, non_blocking=True)
                        ready[i + 1] = copy.record_event()

            return hook

        for i, block in enumerate(net.transformer_blocks):
            if i >= 40:
                block.register_forward_pre_hook(before(i))

    def evict(files):
        for file in files:
            with file.open("rb") as f:
                os.posix_fadvise(f.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)

    class ByStep(nn.Module):
        modulation = True
        @classmethod
        def empty(cls, layer, length, channels):
            obj = cls.__new__(cls)
            nn.Module.__init__(obj)
            obj.register_buffer("values", torch.empty(length, channels, layer.out_features,
                                                      device="meta", dtype=dtype))
            obj.n = 0
            obj.passes = passes
            return obj

        def __init__(self, layer, temb):
            super().__init__()
            self.values = layer(temb)
            self.n = 0
            self.passes = passes

        def forward(self, x):
            val = self.values[self.n // self.passes]
            self.n += 1
            return val

    def prepare(net, scheduler, folder):
        # Fixed resolution and CFG mean two forwards per step. Check rather than silently
        # applying the modulation table to a different scheduler or architecture.
        cfg = scheduler.config
        if not net.config.zero_cond_t or (
            cfg.base_image_seq_len,
            cfg.max_image_seq_len,
            cfg.base_shift,
            cfg.max_shift,
        ) != (256, 8192, 0.5, 0.9):
            raise RuntimeError("Unsupported schedule")
        mu = calculate_shift(1280 * 720 // 256, 256, 8192, 0.5, 0.9)
        scheduler.set_timesteps(
            sigmas=np.linspace(1.0, 1 / steps, steps), device=device, mu=mu
        )
        if snapshot:
            return None
        with safe_open(
            candidate or next(folder.glob("*-00001-of-*.safetensors")), framework="pt", device="cpu"
        ) as f:
            net.time_text_embed.load_state_dict(
                {
                    k.removeprefix("time_text_embed."): f.get_tensor(k).to(
                        device, dtype
                    )
                    for k in f.keys()  # noqa: SIM118
                    if k.startswith("time_text_embed.")
                },
                assign=True,
            )
        pairs = (
            torch.stack([scheduler.timesteps, scheduler.timesteps * 0], dim=1).to(dtype)
            / 1000
        )
        emb = torch.stack([net.time_text_embed(t, t) for t in pairs])
        return nn.functional.silu(emb)

    def load_transformer(scheduler, finish_encoder):
        folder = path / "transformer"
        with init_empty_weights():
            net = QwenImageTransformer2DModel.from_config(
                QwenImageTransformer2DModel.load_config(folder)
            )
        temb = prepare(net, scheduler, folder)
        if snapshot:
            return edit_int8.read(destination, snapshot, net.to(dtype=dtype), Packed,
                                  ByStep, scheduler, finish_encoder, mark, hot.base if hot else None)
        # Pack each block into one pinned region. Individual pin_memory()
        # allocations round 18/72 MiB matrices up to 32/128 MiB on this runtime.
        pools = {}
        from safetensors.torch import load_file
        adapters = load_file(adapter) if lightning else {}
        if candidate:
            loaded = convrot.load(net, candidate, temb, ByStep, adapters, finish_encoder,
                                  ahead, trial[1] == "fast", mark)
            model_cache.release([candidate])
            torch.cuda.empty_cache()
            mark("convrot_loaded")
            return loaded
        todo = set(net.state_dict())
        count = 0
        for i, shard in enumerate(sorted(folder.glob("*.safetensors"))):
            offset = 0
            with (
                ahead(shard) as advance,
                safe_open(shard, framework="pt", device="cpu") as f,
            ):
                for name in f.offset_keys():
                    if finish_encoder and torch.cuda.memory_allocated() > 17 * 2**30:
                        mark("overlap")
                        finish_encoder()
                        finish_encoder = None
                    todo.remove(name)
                    parent, field = name.rsplit(".", 1)
                    layer = net.get_submodule(parent)
                    tensor = f.get_tensor(name)
                    offset += tensor.numel() * tensor.element_size()
                    advance(offset)
                    if tensor.shape != getattr(layer, field).shape:
                        raise ValueError(name)
                    if field == "weight" and parent + ".alpha" in adapters:
                        down = adapters.pop(parent + ".lora_down.weight").to(device,dtype)
                        up = adapters.pop(parent + ".lora_up.weight").to(device,dtype)
                        scale = adapters.pop(parent + ".alpha").item()/down.shape[0]
                        tensor = torch.addmm(tensor.to(device,dtype), up, down, alpha=scale)
                        del up,down
                    block = parent.split(".")
                    stage = (
                        not int8
                        and block[0] == "transformer_blocks"
                        and int(block[1]) >= 41
                        and "_mod." not in parent
                        and isinstance(layer, nn.Linear)
                        and field == "weight"
                    )
                    if stage:
                        key = block[1]
                        if key not in pools:
                            # Eight square and four expansion/projection matrices.
                            pools[key] = torch.empty(
                                24 * net.inner_dim**2, dtype=dtype, pin_memory=True
                            )
                        n = tensor.numel()
                        param = pools[key][:n].view_as(tensor)
                        param.copy_(tensor)
                        pools[key] = pools[key][n:]
                    else:
                        param = tensor.to(device, dtype)
                    setattr(layer, field, nn.Parameter(param, requires_grad=False))
                    del param
                    if (
                        isinstance(layer, nn.Linear)
                        and parent.startswith("transformer_blocks.")
                        and not any(p.is_meta for p in layer.parameters())
                    ):
                        up, leaf = parent.rsplit(".", 1)
                        if "_mod." in parent:
                            packed = ByStep(
                                layer, temb if ".img_mod." in parent else temb[:, :1]
                            )
                        elif int8:
                            packed = Packed(layer)
                        elif int(parent.split(".")[1]) >= 41:
                            packed = Staged(layer)
                        else:
                            packed = layer
                        setattr(net.get_submodule(up), leaf, packed)
                        count += 1
                    del tensor, layer
            evict([shard])
            torch.cuda.empty_cache()
            mark("shard_" + str(i))
        if adapters or todo or count != 840:
            raise ValueError((len(todo), count))
        if not int8:
            if len(pools) != 19 or any(t.numel() for t in pools.values()):
                raise RuntimeError("Unexpected staged layer layout")
            pipeline_transfers(net)
        return net.eval()

    @torch.no_grad()
    def main():
        mark("init")

        pipe = QwenImageEditPlusPipeline.from_pretrained(
            path,
            text_encoder=None,
            transformer=None,
            torch_dtype=dtype,
            local_files_only=True,
            use_safetensors=True,
        )
        pipe.set_progress_bar_config(disable=True)
        mark("pipeline")
        conditions = []
        if not candidate:
            first_read.result()
            preloader.shutdown()
        from safetensors.torch import load_file, save_file

        if warm:
            pipe.text_encoder = hot.encode()
            mark("encoder_restored")
        elif reuse:
            conditions = [load_file(p, device="cuda:0") for p in cached]
        else:
            with ExitStack() as stack:
                for file in sorted((path / "text_encoder").glob("*.safetensors")):
                    stack.enter_context(ahead(file, stop=128 << 20))
                pipe.text_encoder = Qwen2_5_VLForConditionalGeneration.from_pretrained(
                    path / "text_encoder",
                    dtype=dtype,
                    device_map="cuda",
                    local_files_only=True,
                    use_safetensors=True,
                    use_kernels=False,
                ).eval()
            if candidate:
                first_read.result()
                preloader.shutdown()
            if trial:
                torch.cuda.synchronize()
                model_cache.release(model_cache.weights(path / "text_encoder"))
            if hot:
                evict((path / "text_encoder").glob("*.safetensors"))
            mark("encoder")

        def finish_encoder():
            for i, (img, prompt) in enumerate(cases):
                args = {}
                w, h = calculate_dimensions(
                    CONDITION_IMAGE_SIZE, img.width / img.height
                )
                cond = [pipe.image_processor.resize(im, h, w) for im in [img,*refs]]
                for prefix, instruction in [("", prompt), ("negative_", " ")][:passes]:
                    v, mask = pipe.encode_prompt(
                        prompt=instruction, image=cond, device=device
                    )
                    args[prefix + "prompt_embeds"] = v.contiguous()
                    args[prefix + "prompt_embeds_mask"] = (
                        mask
                        if mask is not None
                        else torch.ones(v.shape[:2], device=device, dtype=torch.bool)
                    )
                if suite:
                    save_file(
                        {k: v.contiguous() for k, v in args.items()},
                        out / f"condition-{i}.safetensors",
                    )
                conditions.append(args)
            mark("encoded")
            if hot:
                hot.park(pipe.text_encoder)
            pipe.text_encoder = None
            gc.collect()
            torch.cuda.empty_cache()
            evict((path / "text_encoder").glob("*.safetensors"))
            mark("released")

        if warm:
            finish_encoder()
            prepare(hot.net, pipe.scheduler, path / "transformer")
            pipe.transformer = hot.switch(destination, snapshot, pipe.scheduler)
            mark("switched")
        else:
            pipe.transformer = load_transformer(
                pipe.scheduler, None if reuse else finish_encoder
            )
            if hot:
                hot.remember(pipe.transformer, destination, snapshot)
        tables = [m for m in pipe.transformer.modules() if getattr(m, "modulation", False) is True]
        for table in tables:
            table.passes = passes
        if hot and len(tables) != 120:
            raise RuntimeError("Missing G128 tables")
        if trial and trial[1] == "current" and trial[3].startswith("auditguard"):
            import edit_int8 as guard
            probes = {}
            held = []
            for block in pipe.transformer.transformer_blocks:
                guard.protect(block, Packed, probes, held)
            del probes, block
            print("G128 buffers relocated", len(held), flush=True)
            mark("guard")
        if exporting:
            mark("export_start")
            edit_int8.write(destination, metadata, pipe.transformer, Packed, ByStep, pipe.scheduler)
            mark("export_done")
        if trace:
            pipe.transformer.register_forward_pre_hook(trace.inputs, with_kwargs=True)
            if trial[1] == "fast" and trial[3].startswith("auditguard"):
                from trial_guard import check_projections
                quarantined = check_projections(pipe.transformer, thorough=steps == 40)
                mark("guard")
        pipe.vae.to(device)
        torch.cuda.empty_cache()
        mark("weights")
        torch.cuda.reset_peak_memory_stats()
        warming = ThreadPoolExecutor(max_workers=1)
        tasks = []
        expected = pipe.scheduler.timesteps.clone()

        def step(p, i, t, kw):
            if trace:
                trace.record(f"step_{i+1}", latent=kw["latents"])
            if i == 0 and not torch.equal(expected, p.scheduler.timesteps):
                raise RuntimeError("Schedule changed")
            if i == 0 or (i + 1) % 5 == 0:
                mark(prefix + "step_" + str(i + 1))
            if trial and idx == (0 if steps <= 8 else len(cases) - 3) and i == 0:
                tasks.append(warming.submit(warm_qwen))
            if hot is None and not trial and i == steps//2-1 and idx == len(cases) - 1 and not (suite and int8):
                tasks.append(warming.submit(warm_qwen))
            if i == steps-1:
                if not all(
                    m.n == steps*passes
                    for m in tables
                ):
                    raise RuntimeError("Unexpected schedule")
                for m in tables:
                    m.n = 0
                if idx == len(cases) - 1:
                    pipe.transformer = None
                    gc.collect()
                    torch.cuda.empty_cache()
            return kw

        latents = []
        for idx, ((img, _), args) in enumerate(zip(cases, conditions, strict=True)):
            prefix = f"case_{offset + idx + 1:02}_" if suite or lightning or trial else ""
            torch.cuda.reset_peak_memory_stats()
            seed = 415 + indices[idx] if trial or (lightning and not api) else 416 + offset + idx
            if trace:
                trace.begin(idx+1, seed, img, args)
            mark(prefix + "start")
            latent = pipe(
                output_type="latent",
                image=[img,*refs],
                **args,
                width=1280,
                height=720,
                true_cfg_scale=1.0 if lightning else 4.0,
                num_inference_steps=steps,
                generator=torch.Generator(device=device).manual_seed(seed),
                callback_on_step_end=step,
            ).images
            mark(prefix + "render")
            latents.append(latent.cpu())
            if suite:
                save_file(
                    {"latent": latents[-1].contiguous()},
                    out / f"latent-{idx}.safetensors",
                )
        # Decode after the final forward to avoid competing with resident BF16 weights.
        vae = pipe.vae
        mean = torch.tensor(
            vae.config.latents_mean, device=device, dtype=vae.dtype
        ).view(1, vae.config.z_dim, 1, 1, 1)
        inv_std = 1.0 / torch.tensor(
            vae.config.latents_std, device=device, dtype=vae.dtype
        ).view_as(mean)
        for i, packed in enumerate(latents):
            expanded = pipe._unpack_latents(
                packed.to(device), 720, 1280, pipe.vae_scale_factor
            )
            pixels = vae.decode(
                expanded.to(vae.dtype) / inv_std + mean, return_dict=False
            )[0][:, :, 0]
            image = pipe.image_processor.postprocess(pixels, output_type="pil")[0]
            if image.size != (1280, 720) or max(ImageStat.Stat(image).stddev) < 4:
                raise RuntimeError("Invalid result")
            if preserve is not None:
                image=Image.composite(cases[i][0],image,preserve)
            filename = (f"{offset + i + 1:02}.avif" if suite or trial else
                        f"{indices[i]:02}.avif" if lightning and not api else
                        "cover-0.avif" if api else "edited.avif")
            if trace:
                trace.index = i+1
                trace.record("output", pixels=pixels, rgb=hashlib.sha256(image.tobytes()).hexdigest())
            image.save(
                out / filename,
                format="PNG" if api and not job_file_editorial else "AVIF", quality=86,
            )
            if suite:
                (out / f"latent-{i}.safetensors").unlink()
        mark("finished")
        # A validated API result does not depend on the language model prefetch.
        # The global GPU lock still excludes other jobs until restore succeeds.
        if api:
            marker = out / ".complete.tmp"
            marker.write_text(path.name)
            marker.replace(out / ".complete")
        for task in tasks:
            try:
                task.result()
            except OSError:
                print("Qwen prefetch unavailable", flush=True)
        warming.shutdown()
        if not api:
            (out / ".complete").write_text(digest if suite else path.name)

    try:
        main()
    finally:
        if trial:
            preloader.shutdown()
            model_cache.release(model_cache.weights(path / "text_encoder"))
            model_cache.release(model_cache.weights(destination if snapshot else path / "transformer"))
            if candidate:
                model_cache.release([candidate])


if __name__ == "__main__":
    run()
