"""Offline-only Qwen Edit ConvRot. The serving path never imports this module."""
import json
import os
from contextlib import ExitStack

import torch
from torch import nn
from torch.nn import functional as F
from safetensors import safe_open


def checkpoint(root):
    import fetch_convrot as lock

    base = root / "experiments/convrot"
    marker = base / "verified.json"
    weights = base / lock.REV / lock.FILE
    if (weights.is_symlink() or marker.is_symlink() or weights.stat().st_size != lock.SIZE
            or weights.stat().st_mtime_ns > marker.stat().st_mtime_ns
            or json.loads(marker.read_bytes()) != {
                "revision": lock.REV, "sha256": lock.SHA, "cases": 16, "layers": 840}):
        raise ValueError("Re-run independent ConvRot verification")
    return weights


def basis(device, dtype):
    # Regular H4 with negative anti-diagonal, NOT the Sylvester transform.
    unit = torch.ones(4, 4, device=device, dtype=dtype) - 2 * torch.eye(
        4, device=device, dtype=dtype).flip(1)
    h16 = torch.kron(unit, unit)
    return torch.kron(h16, h16) / 16


def rotate(x, h):
    return (x.reshape(-1, 256) @ h).reshape_as(x)


class Rotated(nn.Module):
    """Keep weights rotated. Apply the optional LoRA to unrotated activations."""

    def __init__(self, q, scale, bias, h, adapter=None, fast=False):
        super().__init__()
        if q.dtype != torch.int8 or q.shape[1] % 256 or scale.shape != (q.shape[0], 1):
            raise ValueError("Unexpected ConvRot layout")
        self.q, self.scale, self.bias, self.h = q, scale.float(), bias, h
        self.adapter, self.fast = adapter, fast

    def forward(self, x):
        y = rotate(x, self.h)
        if self.fast:
            from convrot_kernels import linear
            out = linear(y, self.q, self.scale, self.bias)
        else:
            out = F.linear(y, (self.q * self.scale).to(x.dtype), self.bias)
        if self.adapter is not None:
            down, up, strength = self.adapter
            out = out.add(F.linear(F.linear(x, down), up), alpha=strength)
        return out


def load(net, path, temb, by_step, adapters, finish_encoder, ahead, fast, mark):
    device, dtype = temb.device, temb.dtype
    h = basis(device, dtype)
    state = net.state_dict()
    layers = {key[:-7] for key in state if key.startswith("transformer_blocks.")
              and key.endswith(".weight") and isinstance(net.get_submodule(key[:-7]), nn.Linear)}
    extra = {name + suffix for name in layers for suffix in (".weight_scale", ".comfy_quant")}
    if len(layers) != 840:
        raise ValueError("Unexpected architecture")
    with ExitStack() as mapping, ahead(path) as advance, path.open("rb") as stream:
        f = mapping.enter_context(safe_open(path, framework="pt", device="cpu"))
        if set(f.keys()) != set(state) | extra | {"__index_timestep_zero__"}:
            raise ValueError("Unexpected checkpoint keys")
        offset = 0
        retired = 0
        # The file stores biases, scales and small BF16 parameters before I8 matrices.
        for key in f.offset_keys():
            # safetensors maps one large file. Periodically unmap completed
            # weights before advising the kernel to release only their pages.
            # Keep the header and scale table hot for subsequent accesses.
            if offset - retired >= 2048 << 20:
                del t
                mapping.close()
                del f
                begin = max(retired, 256 << 20)
                os.posix_fadvise(stream.fileno(), begin, offset-begin, os.POSIX_FADV_DONTNEED)
                retired = offset
                f = mapping.enter_context(safe_open(path, framework="pt", device="cpu"))
            t = f.get_tensor(key)
            offset += t.nbytes
            advance(offset)
            if key not in state:
                continue
            if t.shape != state[key].shape:
                raise ValueError(key)
            parent, field = key.rsplit(".", 1)
            layer = net.get_submodule(parent)
            if parent not in layers or field != "weight":
                if not t.is_floating_point():
                    raise ValueError(key)
                setattr(layer, field, nn.Parameter(t.to(device, dtype), requires_grad=False))
                continue
            if finish_encoder and torch.cuda.memory_allocated() > 16640 << 20:
                mark("overlap")
                finish_encoder()
                finish_encoder = None
            if layer.bias is not None and layer.bias.is_meta:
                raise ValueError("Expected bias before quantized weight")
            adapter = None
            if parent + ".alpha" in adapters:
                down = adapters.pop(parent + ".lora_down.weight").to(device, dtype)
                up = adapters.pop(parent + ".lora_up.weight").to(device, dtype)
                adapter = down, up, adapters.pop(parent + ".alpha").item() / down.shape[0]
            module = Rotated(t.to(device), f.get_tensor(parent + ".weight_scale").to(device),
                             layer.bias, h, adapter, fast and "_mod." not in parent)
            if "_mod." in parent:
                module = by_step(module, temb if ".img_mod." in parent else temb[:, :1])
            container, leaf = parent.rsplit(".", 1)
            setattr(net.get_submodule(container), leaf, module)
    if adapters or finish_encoder or any(p.is_meta for p in net.parameters()):
        raise RuntimeError("Incomplete load")
    return net.eval()
