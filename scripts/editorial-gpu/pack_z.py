"""Build a verified, revision-specific CPU BF16 cache. Never edit upstream files."""

import hashlib
import json
import os
import shutil
import struct
import tempfile
from pathlib import Path


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def convert(src, dst, expected):
    import torch
    from safetensors import safe_open

    if src.is_symlink() or sha(src) != expected:
        raise ValueError("Snapshot mismatch")
    offsets = {}
    size = 0
    with safe_open(src, framework="pt", device="cpu") as data:
        keys = data.offset_keys()
        for key in keys:
            t = data.get_tensor(key)
            if t.dtype != torch.float32:
                raise ValueError("Unexpected source dtype")
            end = size + t.numel() * 2
            offsets[key] = {
                "dtype": "BF16",
                "shape": list(t.shape),
                "data_offsets": [size, end],
            }
            size = end
        header = json.dumps(
            {"__metadata__": {"format": "pt"}, **offsets}, separators=(",", ":")
        ).encode()
        header += b" " * (-len(header) % 8)
        with dst.open("xb") as f:
            f.write(struct.pack("<Q", len(header)))
            f.write(header)
            for key in keys:
                bf = data.get_tensor(key).to(torch.bfloat16)
                f.write(memoryview(bf.view(torch.uint8).numpy()).cast("B"))
            f.flush()
            os.fsync(f.fileno())
        with safe_open(dst, framework="pt", device="cpu") as result:
            if result.keys() != data.keys():
                raise ValueError("Missing weights")
            for key in keys:
                if not torch.equal(
                    result.get_tensor(key).view(torch.int16),
                    data.get_tensor(key).to(torch.bfloat16).view(torch.int16),
                ):
                    raise ValueError(key)
    print(src.name, len(keys), "tensors verified", size, flush=True)
    return size


def main():
    home = Path.home() / "miro-art"
    models = home / "models"
    plan = next(
        p
        for p in json.loads((home / "bin/models.lock.json").read_bytes())
        if p["profile"] == "z"
    )
    rev = plan["revision"]
    root = models / "z" / rev
    target = models / ("z-bf16-" + rev)
    if (
        target.exists()
        or target.is_symlink()
        or (root / ".ready").read_text().strip() != rev
    ):
        raise RuntimeError("Check snapshot and output")
    shards = [
        (root / name, size, digest)
        for name, size, digest in plan["files"]
        if name.startswith("transformer/") and name.endswith(".safetensors")
    ]
    if (
        len(shards) != 3
        or shutil.disk_usage(models).free < (7 << 30) + sum(x[1] for x in shards) // 2
    ):
        raise RuntimeError("Insufficient space or unexpected layout")
    with tempfile.TemporaryDirectory(dir=models, prefix=".packing-") as name:
        dest = Path(name)
        total = 0
        for src, _, digest in sorted(shards):
            total += convert(src, dest / src.name, digest)
        shutil.copyfile(root / "transformer/config.json", dest / "config.json")
        index = "diffusion_pytorch_model.safetensors.index.json"
        mapping = json.loads((root / "transformer" / index).read_bytes())
        mapping["metadata"]["total_size"] = total
        (dest / index).write_text(json.dumps(mapping))
        manifest = {p.name: [p.stat().st_size, sha(p)] for p in dest.iterdir()}
        (dest / ".ready").write_text(json.dumps({"revision": rev, "files": manifest}))
        os.rename(dest, target)
    print("Cache verified", rev, total)


if __name__ == "__main__":
    main()
