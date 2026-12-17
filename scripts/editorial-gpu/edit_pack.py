"""Generate verified partial safetensors packs locally. Does not publish to the serving path."""
import argparse
import hashlib
import json
import os
import shutil
import tempfile
import time
from pathlib import Path

os.environ["CUDA_VISIBLE_DEVICES"] = ""
import torch
from safetensors import safe_open
from safetensors.torch import save_file


def pack(x, group):
    w = x.bfloat16().view(-1, group).float()
    scale = (w.abs().amax(dim=1, keepdim=True) / 127).clamp_min(1e-12)
    return (w / scale).round().to(torch.int8), scale.bfloat16()


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def measure(path):
    n = 0
    start = time.monotonic()
    with safe_open(path, framework="pt", device="cpu") as f:
        for name in f.offset_keys():
            x = f.get_tensor(name)
            n += x.nbytes
            x.clone()
    return n, time.monotonic() - start


def convert(src, dst, group):
    # Bound export size even when a download is active. Reserve 26 GiB + 9 GiB for Base.
    if dst.exists() or shutil.disk_usage(dst.parent).free < (35 << 30) + src.stat().st_size:
        raise RuntimeError("destination exists or insufficient space")
    sha = digest(src)
    manifest = dict(source=src.name, revision=src.parents[1].name, sha256=sha, group=group, tensors={})
    with tempfile.TemporaryDirectory(dir=dst.parent) as tmp:
        folder = Path(tmp)
        start = time.monotonic()
        chunk = {}
        chunks = []
        size = 0

        def flush():
            p = folder / f"{len(chunks):04d}.safetensors"
            save_file(chunk, p)
            with safe_open(p, framework="pt", device="cpu") as f:
                if set(f.keys()) != set(chunk) or not all(torch.equal(f.get_tensor(k), v) for k,v in chunk.items()):
                    raise RuntimeError("read-back mismatch")
            chunks.append(dict(file=p.name, sha256=digest(p)))
            chunk.clear()

        with safe_open(src, framework="pt", device="cpu") as f:
            for name in f.offset_keys():
                x = f.get_tensor(name)
                entry = dict(chunk=len(chunks), shape=list(x.shape))
                if (name.startswith("transformer_blocks.") and "_mod." not in name
                        and name.endswith(".weight") and x.ndim == 2):
                    q, scale = pack(x, group)
                    chunk[name + ".q"], chunk[name + ".scale"] = q, scale
                    size += q.nbytes + scale.nbytes
                    entry["packed"] = True
                else:
                    chunk[name] = x.bfloat16()
                    size += chunk[name].nbytes
                    entry["packed"] = False
                manifest["tensors"][name] = entry
                if size >= 128 << 20:
                    flush()
                    size = 0
            if chunk:
                flush()
        manifest["chunks"] = chunks
        (folder / "manifest.json").write_text(json.dumps(manifest, sort_keys=True))
        print("verified",len(manifest["tensors"]), "tensors", len(chunks), "chunks", time.monotonic()-start)
        # Compare warm CPU materialization only. No GPU or end-to-end speed claim.
        for _ in range(3):
            before = measure(src)
            after = [measure(folder / c["file"]) for c in chunks]
            print("warm clone (bytes,seconds)", before, (sum(v for v,t in after),sum(t for v,t in after)))
        folder.rename(dst)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--shard", type=int, choices=range(1,6), required=True)
    parser.add_argument("--group", type=int, choices=(32,64,128), default=128)
    args = parser.parse_args()
    torch.set_num_threads(2)
    src, = Path("models/edit").glob(f"*/transformer/*-{args.shard:05}-of-00005.safetensors")
    convert(src, Path(f"results/edit-{src.parents[1].name}-g{args.group}-{args.shard}"),args.group)
