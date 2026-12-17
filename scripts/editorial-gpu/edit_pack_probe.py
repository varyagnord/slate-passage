"""Measure grouped quantization on real BF16 layers without touching the service or CUDA."""
import json
import os
import tempfile
import time
from pathlib import Path

os.environ["CUDA_VISIBLE_DEVICES"] = ""
import torch
from safetensors import safe_open
from safetensors.torch import save_file, load_file


def pack(x, group):
    w = x.reshape(-1, group).float()
    scale = (w.abs().amax(dim=1, keepdim=True) / 127).clamp_min(1e-12)
    return {"q": (w / scale).round().to(torch.int8), "scale": scale.bfloat16()}


def probe():
    torch.set_num_threads(2)
    root, = Path("models/edit").glob("*/transformer")
    mapping = json.loads(next(root.glob("*index.json")).read_text())["weight_map"]
    for i in (0, 29, 59):
        for leaf in ("attn.to_q", "img_mlp.net.0.proj", "attn.to_out.0"):
            name = f"transformer_blocks.{i}.{leaf}.weight"
            with safe_open(root / mapping[name], framework="pt", device="cpu") as src:
                x = src.get_tensor(name).bfloat16()
                for size in (128, 64, 32):
                    start = time.monotonic()
                    data = pack(x, size)
                    elapsed = time.monotonic() - start
                    with tempfile.TemporaryDirectory(dir="results") as tmp:
                        path = Path(tmp) / "probe.safetensors"
                        save_file(data, path)
                        saved = load_file(path)
                        assert all(torch.equal(saved[k], v) for k,v in data.items())
                        recovered = (saved["q"] * saved["scale"]).view_as(x)
                        error = (recovered.float()-x.float()).norm()/x.float().norm()
                        print(name, size, path.stat().st_size, round(elapsed,4), float(error), flush=True)
                        del data, saved, recovered


if __name__ == "__main__":
    probe()
