"""Offline Z-Image generation and profiling. Run only on an isolated RTX 3090."""

import json
import os
import re
import sys
import time
from pathlib import Path

os.environ.update(
    CUBLAS_WORKSPACE_CONFIG=":4096:8",
    HF_HUB_OFFLINE="1",
    TRANSFORMERS_OFFLINE="1",
    CUDA_VISIBLE_DEVICES="0",
    USE_HUB_KERNELS="NO",
)


def job(home, name):
    if name == "smoke":
        return (
            str(time.time_ns()),
            "z",
            0,
            [
                "Miniature cobalt shopping cart carrying an emerald globe, 3D product photography"
            ],
        )
    if not re.fullmatch("[a-f0-9]{32}", name):
        raise ValueError("Invalid job ID")
    path = home / "jobs" / (name + ".json")
    if not path.is_file() or path.is_symlink() or path.stat().st_size > 65536:
        raise ValueError("Invalid job file")
    items = json.loads(path.read_bytes())
    profile = "z"
    plain = 0
    if isinstance(items, dict):
        plain = items.pop("plain", 0)
        if type(plain) is not int or not 0 <= plain <= 6:
            raise ValueError("Invalid batch partition")
        if set(items) != {"profile", "briefs"} or items["profile"] not in ("z","base"):
            raise ValueError("Invalid profile")
        profile, items = items["profile"], items["briefs"]
    if (
        not isinstance(items, list)
        or plain > len(items)
        or not 1 <= len(items) <= 12
        or not all(isinstance(q, str) and 8 <= len(q.strip()) <= 900 for q in items)
        or (home / "results" / name).exists()
        or (home / "results" / name).is_symlink()
    ):
        raise ValueError("Expected new batch of 1–12 briefs")
    return name, profile, plain, items


def batch(home, name):
    key, _, _, items = job(home, name)
    return key, items


def styled(scene):
    return (
        "Editorial illustration for an ecommerce engineering blog, "
        + scene
        + ", cobalt blue and emerald, navy outlines, ivory backdrop, gold accents, "
        "clear silhouette, soft studio shadows, no lettering"
    )


def publish(run, count, revision):
    """Last access to the batch. The relay may now remove the entire directory."""
    files = [run / "load.json"]
    for i in range(count):
        files.extend([run / f"cover-{i}.avif", run / f"timing-{i}.json"])
    if not count or any(
        p.is_symlink() or not p.is_file() or not p.stat().st_size for p in files
    ):
        raise ValueError("Incomplete batch")
    marker = run / ".complete.tmp"
    with marker.open("x") as handle:
        handle.write(revision)
    marker.replace(run / ".complete")


def main(hot=None):
    home = Path.home() / "miro-art"
    name, profile, plain, briefs = job(home, sys.argv[1])
    run = home / "results" / name
    start = time.monotonic()
    base = profile == "base"
    plan = json.loads((home / "bin/z-base.lock.json").read_text()) if base else next(
        m
        for m in json.loads((home / "bin/models.lock.json").read_text())
        if m["profile"] == profile
    )
    path = home / "models" / profile / plan["revision"]
    if (path / ".ready").read_text().strip() != plan["revision"] or not (
        home / "models/.runtime"
    ).is_file():
        raise RuntimeError("Incomplete offline snapshot")
    from concurrent.futures import ThreadPoolExecutor
    from threading import Event

    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from model_cache import GGUF, VISION, layout, prime, release, weights

    folder = layout(path)
    if sys.argv[2:] == ["--check"]:
        return
    if sys.argv[2:]:
        raise ValueError("Unexpected options")
    warm = hot is not None and "pipe" in hot
    if hot is not None and (base or (warm and hot["revision"] != plan["revision"])):
        raise ValueError("Unexpected resident profile")
    stop = Event()
    pool = ThreadPoolExecutor(max_workers=1)
    ahead = None if warm else pool.submit(prime, weights(path / "text_encoder"), 2048, 320, stop=stop)
    import torch

    torch.manual_seed(416)
    torch.use_deterministic_algorithms(True)
    from PIL import ImageStat

    if (
        "3090" not in torch.cuda.get_device_name(0)
        or (not warm and torch.cuda.mem_get_info()[0] < 21 * 2**30)
    ):
        raise RuntimeError("GPU0 unavailable")
    run.mkdir(mode=0o700, parents=True)
    t = time.monotonic()
    phases = {"imports_and_cuda": round(t - start, 3)}
    last = t

    def mark(key):
        nonlocal last
        torch.cuda.synchronize()
        now = time.monotonic()
        phases[key] = round(now - last, 3)
        last = now

    import gc

    from diffusers import ZImagePipeline, ZImageTransformer2DModel
    from transformers import Qwen3Model

    if warm:
        pipe = hot["pipe"]
        pipe.scheduler = type(pipe.scheduler).from_config(pipe.scheduler.config)
        for tensor in hot["parked"]:
            tensor.data = tensor.data.cuda()
    else:
        ahead.result()
        encoder = Qwen3Model.from_pretrained(
            path / "text_encoder",
            dtype=torch.bfloat16,
            local_files_only=True,
            use_safetensors=True,
            use_kernels=False,
            device_map="cuda",
        )
        mark("encoder_load")
        ahead = pool.submit(prime, weights(folder), 1024, 320, stop=stop)
        pipe = ZImagePipeline.from_pretrained(
            path,
            transformer=None,
            text_encoder=encoder,
            torch_dtype=torch.bfloat16,
            local_files_only=True,
            use_safetensors=True,
            low_cpu_mem_usage=True,
        )
        del encoder
        mark("pipeline_init")
    with torch.inference_mode():
        encoded = [
            pipe.encode_prompt(
                q if idx < plain else styled(q),
                device=torch.device("cuda"),
                do_classifier_free_guidance=base,
                negative_prompt="" if base else None,
                max_sequence_length=256,
            )
            for idx, q in enumerate(briefs)
        ]
    mark("encode_batch")
    if hot is not None:
        from hot_weights import blocks
        if not warm:
            hot["parked"] = blocks(pipe.text_encoder, 1536 << 20)
        for tensor in hot["parked"]:
            tensor.data = tensor.data.cpu()
        torch.cuda.empty_cache()
    if not warm:
        if hot is None:
            pipe.text_encoder = None
        gc.collect()
        torch.cuda.empty_cache()
        mark("encoder_release")
        release(weights(path / "text_encoder"))
        ahead.result()
        pipe.transformer = ZImageTransformer2DModel.from_pretrained(
            folder,
            local_files_only=True,
            use_safetensors=True,
            torch_dtype=torch.bfloat16,
            device_map={"": "cuda:0"},
            low_cpu_mem_usage=True,
        )
        pipe.vae.to("cuda")
        if hot is not None:
            hot.update(pipe=pipe, revision=plan["revision"])
    mark("remaining_weights")
    load_seconds = round(time.monotonic() - t, 2)
    print("load_seconds", load_seconds, run.name, flush=True)
    (run / "load.json").write_text(
        json.dumps(
            {
                "profile": profile,
                "seconds": load_seconds,
                "stages_s": phases,
                "peak_allocated_mib": torch.cuda.max_memory_allocated() // 2**20,
            }
        )
    )
    # Give the GGUF room before restoring llama-server. Avoid demand paging on SATA.
    release(weights(folder) + weights(path / "vae"))
    restore = None if hot is not None else pool.submit(prime, [GGUF, VISION], 20480, 320, stop=stop)
    sizes = [(1280, 720)] * len(briefs)
    # Record events on the current stream without synchronizing each denoising step.
    events = {}

    handles = []
    def track(module, label):
        def stamp():
            event = torch.cuda.Event(enable_timing=True)
            event.record()
            return event

        def enter(*_):
            events.setdefault(label, []).append([stamp()])

        def leave(*_):
            events[label][-1].append(stamp())

        handles.append(module.register_forward_pre_hook(enter))
        handles.append(module.register_forward_hook(leave))

    track(pipe.transformer, "transformer")
    track(pipe.vae.decoder, "decoder")
    for i, (w, h) in enumerate(sizes):
        events.clear()
        torch.cuda.reset_peak_memory_stats()
        t = time.monotonic()
        torch.manual_seed(416 + i)
        with torch.inference_mode():
            params = {
                "prompt_embeds": encoded[i][0],
                "negative_prompt_embeds": encoded[i][1] if base else None,
                "guidance_scale": 4.0 if base else 0.0,
                "num_inference_steps": 30 if base else 9,
            }
            image = pipe(
                **params,
                width=w,
                height=h,
                generator=torch.Generator(device="cuda").manual_seed(416 + i),
                max_sequence_length=256,
            ).images[0]
        torch.cuda.synchronize()
        stats = {
            "profile": profile,
            "width": w,
            "height": h,
            "seconds": round(time.monotonic() - t, 3),
            "allocated_mib": torch.cuda.max_memory_allocated() // 2**20,
            "reserved_mib": torch.cuda.max_memory_reserved() // 2**20,
            "free_mib": torch.cuda.mem_get_info()[0] // 2**20,
        }
        stats["stream_ms"] = {
            label: [round(a.elapsed_time(b), 2) for a, b in pairs]
            for label, pairs in events.items()
        }
        stats["seed"] = 416 + i
        save_start = time.monotonic()
        if image.size != (w, h) or max(ImageStat.Stat(image).stddev) < 4:
            raise RuntimeError("Invalid image")
        image.save(run / f"cover-{i}.avif", quality=83)
        stats["validate_avif_ms"] = round((time.monotonic() - save_start) * 1000, 2)
        stats["bytes"] = (run / f"cover-{i}.avif").stat().st_size
        (run / f"timing-{i}.json").write_text(json.dumps(stats))
        print(json.dumps(stats), flush=True)
    for hook in handles:
        hook.remove()
    publish(run, len(briefs), plan["revision"])
    print("outputs_ready_seconds", round(time.monotonic() - start, 3), flush=True)
    from concurrent.futures import TimeoutError

    if hot is not None:
        pool.shutdown()
        return
    try:
        restore.result(timeout=100)
    except TimeoutError:
        stop.set()
    pool.shutdown()
    restore.result()


if __name__ == "__main__":
    main()
