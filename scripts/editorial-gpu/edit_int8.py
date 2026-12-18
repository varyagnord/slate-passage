"""Lossless snapshot of the existing GPU G128 result, one fixed schedule per pack."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat

REV = "6f3ccc0b56e431dc6a0c2b2039706d7d26f22cb9"
ADAPTER = {4: "22226e8d05d354bb356627d428809f5afd7819399b077238a2b70a82883a904f",
           8: "a9e81a58a78f260f67b337a6f615e8fa4cd3bc79847c77b7d61a581b789b1ba8",
           40: None}
MIB = 1 << 20


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def folder(root, steps):
    if steps not in ADAPTER:
        raise ValueError("Unsupported profile")
    return root / "models" / f"edit-g128-v1-{REV}-{steps}"


def profile(path, steps):
    if path.name != REV:
        raise ValueError("Unexpected revision")
    return dict(format=1, revision=REV, steps=steps, adapter=ADAPTER[steps],
                width=1280, height=720, group=128,
                config=digest(path/"transformer/config.json"),
                scheduler=digest(path/"scheduler/scheduler_config.json"))


def filename(i):
    return f"{i:02}.safetensors"


def validate(directory, expected, lock):
    manifest = directory / "manifest.json"
    if (directory.is_symlink() or manifest.is_symlink() or manifest.stat().st_size > MIB
            or digest(manifest) != lock):
        raise ValueError("Invalid INT8 identity")
    data = json.loads(manifest.read_bytes())
    if data["profile"] != expected or len(data["chunks"]) != 61:
        raise ValueError("Incompatible INT8 snapshot")
    for i, row in enumerate(data["chunks"]):
        p = directory / filename(i)
        info = p.lstat()
        if (not stat.S_ISREG(info.st_mode) or info.st_size != row["size"]
                or not 0 < info.st_size < 512*MIB):
            raise ValueError("Invalid INT8 shard")
    return data


def write(directory, metadata, net, packed, by_step, scheduler):
    import torch
    from safetensors.torch import save_file, load_file
    tmp = directory.with_suffix(".building")
    if directory.exists() or shutil.disk_usage(directory.parent).free < 23 << 30:
        raise RuntimeError("Need a new destination and 23 GiB of free space")
    tmp.mkdir(mode=0o700)
    chunks = []
    counts = [0, 0]
    state = net.state_dict()
    for i in range(61):
        prefix = f"transformer_blocks.{i-1}." if i else ""
        part = {k: v for k, v in state.items() if (
            k.startswith(prefix) if i else not k.startswith("transformer_blocks."))}
        if i:
            for name, layer in net.transformer_blocks[i-1].named_modules():
                key = prefix + name
                if isinstance(layer, packed):
                    part[key+".weight"] = layer.weight
                    part[key+".scale"] = layer.scale
                    counts[0] += 1
                elif isinstance(layer, by_step):
                    part[key+".values"] = layer.values
                    counts[1] += 1
        if shutil.disk_usage(tmp).free < 9 << 30:
            raise RuntimeError("Disk pressure during INT8 export")
        file = tmp / filename(i)
        cpu = {k: v.detach().contiguous().cpu() for k,v in part.items()}
        save_file(cpu, file)
        with file.open("rb") as stream:
            os.fsync(stream.fileno())
            check = load_file(file)
            if set(check) != set(cpu) or any(
                not torch.equal(t.view(torch.uint8), check[k].view(torch.uint8))
                for k,t in cpu.items()
            ):
                raise ValueError("INT8 snapshot readback mismatch")
            del check, cpu
            chunks.append(dict(size=file.stat().st_size, sha256=digest(file)))
            os.posix_fadvise(stream.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
        if i % 10 == 0:
            print("verified INT8 chunk", i, flush=True)
    if counts != [720,120]:
        raise ValueError("Unexpected INT8 topology")
    manifest = tmp / "manifest.json"
    manifest.write_text(json.dumps(dict(profile=metadata, chunks=chunks,
                                        schedule=scheduler.timesteps.tolist(),
                                        torch=str(torch.__version__)), sort_keys=True))
    with manifest.open("rb") as f:
        os.fsync(f.fileno())
    lock = digest(manifest)
    validate(tmp, metadata, lock)
    if directory.exists():
        raise FileExistsError(directory)
    tmp.rename(directory)
    print("verified INT8 manifest", lock, flush=True)


# A pack is selectable only after its complete manifest has been verified.
def select(directory, metadata, lock):
    if lock.is_symlink() or not lock.is_file() or lock.stat().st_size > 65:
        raise ValueError("Invalid snapshot lock")
    return validate(directory, metadata, lock.read_text(encoding="ascii").strip())


def verified_chunk(directory, manifest, i):
    p = directory / filename(i)
    if p.is_symlink() or digest(p) != manifest["chunks"][i]["sha256"]:
        raise ValueError(f"Bad INT8 digest for chunk {i}")
    return p


def protect(block, packed, probes, held):
    """Check resident INT8 matrix buffers while the next file is being read."""
    import torch

    def unstable(x, matrix):
        reference = torch._int_mm(x, matrix.T)
        changed = torch.zeros((), dtype=torch.bool, device=x.device)
        for _ in range(24):
            changed |= (torch._int_mm(x, matrix.T) != reference).any()
        return changed.item()

    for name, layer in block.named_modules():
        if not isinstance(layer, packed):
            continue
        weight = layer.weight.view(layer.shape)
        k = weight.size(1)
        if k not in probes:
            rng = torch.Generator(device=weight.device).manual_seed(416)
            probes[k] = torch.randint(-127, 128, (7728, k), device=weight.device,
                                      dtype=torch.int8, generator=rng)
        if not unstable(probes[k], weight):
            continue
        if len(held) >= 8:
            raise RuntimeError("Too many suspect projections")
        held.append(layer.weight)
        replacement = weight.clone()
        if not torch.equal(replacement, weight) or unstable(probes[k], replacement):
            raise RuntimeError(f"Unstable packed projection {name}")
        layer.weight = replacement.view_as(layer.weight)


def read(directory, manifest, net, packed, by_step, scheduler, finish_encoder, mark):
    from concurrent.futures import ThreadPoolExecutor
    from safetensors.torch import load_file
    import torch

    if (str(torch.__version__) != manifest["torch"]
            or scheduler.timesteps.tolist() != manifest["schedule"]):
        raise ValueError("INT8 runtime or step schedule differs")
    target = scheduler.timesteps.device
    counts = [0, 0]

    probes = {}
    net.held_buffers = []

    def initialize(layer, prefix, values):
        expected = layer.state_dict()
        if values.keys() != expected.keys():
            raise ValueError(f"Invalid parameter set in {prefix}")
        for key, tensor in values.items():
            ref = expected[key]
            if tensor.shape != ref.shape or tensor.dtype != ref.dtype:
                raise ValueError(f"Invalid layout in {prefix}.{key}")
        layer.load_state_dict({k: v.to(target) for k,v in values.items()}, strict=True, assign=True)

    # Read and hash the next file while copying the previous block to CUDA.
    # Host mappings are retired after the synchronous upload, not kept for inference.
    with ThreadPoolExecutor(max_workers=1) as pool:
        future = pool.submit(verified_chunk, directory, manifest, 0)
        for i in range(61):
            p = future.result()
            if i < 60:
                future = pool.submit(verified_chunk, directory, manifest, i+1)
            if finish_encoder and torch.cuda.memory_allocated() > 16640 << 20:
                mark("overlap")
                finish_encoder()
                finish_encoder = None
            tensors = load_file(p, device="cpu")
            if not i:
                for name, child in net.named_children():
                    if name != "transformer_blocks":
                        prefix = name + "."
                        initialize(child, name, {k[len(prefix):]: tensors.pop(k)
                                                for k in list(tensors) if k.startswith(prefix)})
                if tensors:
                    raise ValueError("Unrecognized shared tensors")
            else:
                block = net.transformer_blocks[i-1]
                for name, layer in list(block.named_modules()):
                    if not isinstance(layer, torch.nn.Linear):
                        continue
                    parent, leaf = name.rsplit(".", 1)
                    if "_mod." in name:
                        replacement = by_step.empty(layer, len(manifest["schedule"]),
                                                    2 if ".img_mod." in "."+name else 1)
                        counts[1] += 1
                    else:
                        replacement = packed.empty(layer)
                        counts[0] += 1
                    setattr(block.get_submodule(parent), leaf, replacement)
                prefix = f"transformer_blocks.{i-1}."
                if any(not k.startswith(prefix) for k in tensors):
                    raise ValueError("INT8 block mismatch")
                initialize(block, prefix, {k[len(prefix):]: v for k,v in tensors.items()})
            del tensors
            if i:
                protect(block, packed, probes, net.held_buffers)
            with p.open("rb") as stream:
                os.posix_fadvise(stream.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
    if counts != [720,120] or finish_encoder or any(v.is_meta for v in net.state_dict().values()):
        raise RuntimeError("Incomplete INT8 load")
    print("G128 buffers relocated", len(net.held_buffers), flush=True)
    mark("g128_loaded")
    return net.eval()
