"""Offline Qwen Edit 2511 benchmark for Red. Fixed 1280x720, 40 steps, CFG 4."""

import gc
import json
import os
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


def validate(home, argv):
    if (
        not argv
        or argv[0] not in ("edit8", "edit16")
        or argv[1:] not in ([], ["--check"])
    ):
        raise ValueError("Expected edit8 or edit16")
    task = argv[0]
    out = home / "results" / task
    src = home / "jobs" / (task + ".avif")
    brief = src.with_suffix(".txt")
    for item, limit in ((src, 2097152), (brief, 4096)):
        if (
            item.is_symlink()
            or not item.is_file()
            or not 1 <= item.stat().st_size <= limit
        ):
            raise ValueError("Invalid input")
    prompt = brief.read_text(encoding="utf-8").strip()
    if not 8 <= len(prompt) <= 900 or not prompt.isprintable():
        raise ValueError("Expected one line")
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


if __name__ == "__main__":
    out, src, prompt, path = validate(root, sys.argv[1:])
    from PIL import Image, ImageStat

    with Image.open(src, formats=["AVIF"]) as original:
        if original.size != (1280, 720) or original.n_frames != 1:
            raise ValueError("Expected a single 1280x720 AVIF")
        img = original.convert("RGB")
    if sys.argv[-1] == "--check":
        sys.exit(0)
    out.mkdir(mode=0o700)
    int8 = sys.argv[1] == "edit8"
    start = time.monotonic()

    # Overlap the first encoder read with importing the CUDA runtime. Limit the
    # working set to one shard and keep all reads inside our service cgroup.
    def preheat():
        first = next(iter(sorted((path / "text_encoder").glob("*.safetensors"))))
        with first.open("rb") as f, ThreadPoolExecutor(max_workers=3) as pool:
            size = min(first.stat().st_size, 4096 << 20)
            for offset in range(0, size, 96 << 20):
                group = [
                    pool.submit(touch, f.fileno(), i, min(size - i, 8 << 20))
                    for i in range(offset, min(offset + (96 << 20), size), 8 << 20)
                ]
                for job in group:
                    job.result()

    preloader = ThreadPoolExecutor(max_workers=1)
    first_read = preloader.submit(preheat)
    import numpy as np
    import torch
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
        or torch.cuda.mem_get_info()[0] < 21 * 2**30
    ):
        raise RuntimeError("GPU0 unavailable")
    stats = {}

    def mark(label):
        torch.cuda.synchronize()
        stats[label] = [
            round(time.monotonic() - start, 3),
            torch.cuda.memory_allocated() >> 20,
            torch.cuda.max_memory_allocated() >> 20,
            torch.cuda.max_memory_reserved() >> 20,
        ]
        print(label, stats[label], flush=True)
        (out / "stats.json").write_text(json.dumps(stats))

    from diffusers.pipelines.qwenimage.pipeline_qwenimage_edit_plus import (
        calculate_shift,
    )

    def warm_qwen():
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
                    if mem < 5 * 1024 * 1024:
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
        def __init__(self, layer, temb):
            super().__init__()
            self.values = layer(temb)
            self.n = 0

        def forward(self, x):
            val = self.values[self.n // 2]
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
        with safe_open(
            next(folder.glob("*-00001-of-*.safetensors")), framework="pt", device="cpu"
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
        mu = calculate_shift(1280 * 720 // 256, 256, 8192, 0.5, 0.9)
        scheduler.set_timesteps(
            sigmas=np.linspace(1.0, 1 / 40, 40), device=device, mu=mu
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
        # Pack each block into one pinned region. Individual pin_memory()
        # allocations round 18/72 MiB matrices up to 32/128 MiB on this runtime.
        pools = {}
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
        if todo or count != 840:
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
        args = {}
        first_read.result()
        preloader.shutdown()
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
        mark("encoder")

        def finish_encoder():
            w, h = calculate_dimensions(CONDITION_IMAGE_SIZE, img.width / img.height)
            cond = [pipe.image_processor.resize(img, h, w)]
            for prefix, instruction in [("", prompt), ("negative_", " ")]:
                v, mask = pipe.encode_prompt(
                    prompt=instruction, image=cond, device=device
                )
                args[prefix + "prompt_embeds"] = v.contiguous()
                args[prefix + "prompt_embeds_mask"] = (
                    mask
                    if mask is not None
                    else torch.ones(v.shape[:2], device=device, dtype=torch.bool)
                )
            mark("encoded")
            pipe.text_encoder = None
            gc.collect()
            torch.cuda.empty_cache()
            evict((path / "text_encoder").glob("*.safetensors"))
            mark("released")

        pipe.transformer = load_transformer(pipe.scheduler, finish_encoder)
        pipe.vae.to(device)
        torch.cuda.empty_cache()
        mark("weights")
        torch.cuda.reset_peak_memory_stats()
        warming = ThreadPoolExecutor(max_workers=1)
        tasks = []
        expected = pipe.scheduler.timesteps.clone()

        def step(p, i, t, kw):
            if i == 0 and not torch.equal(expected, p.scheduler.timesteps):
                raise RuntimeError("Schedule changed")
            if i == 0 or (i + 1) % 5 == 0:
                mark("step_" + str(i + 1))
            if i == 19:
                tasks.append(warming.submit(warm_qwen))
            if i == 39:
                if not all(
                    m.n == 80
                    for m in pipe.transformer.modules()
                    if isinstance(m, ByStep)
                ):
                    raise RuntimeError("Unexpected schedule")
                pipe.transformer = None
                gc.collect()
                torch.cuda.empty_cache()
            return kw

        image = pipe(
            image=[img],
            **args,
            width=1280,
            height=720,
            true_cfg_scale=4.0,
            num_inference_steps=40,
            generator=torch.Generator(device=device).manual_seed(416),
            callback_on_step_end=step,
        ).images[0]
        mark("render")
        if image.size != (1280, 720) or max(ImageStat.Stat(image).stddev) < 4:
            raise RuntimeError("Invalid result")
        image.save(out / "edited.avif", quality=86)
        mark("finished")
        for task in tasks:
            try:
                task.result()
            except OSError:
                print("Qwen prefetch unavailable", flush=True)
        warming.shutdown()
        (out / ".complete").write_text(path.name)

    main()
