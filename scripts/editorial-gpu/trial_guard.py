"""Offline diagnostic for transient projection errors on synthetic fixtures."""
import torch

from convrot import Rotated


def inconsistent(q, weight, repeats):
    baseline = torch._int_mm(q, weight.T)
    failures = torch.zeros((), device=q.device, dtype=torch.int32)
    for _ in range(repeats):
        failures += (torch._int_mm(q, weight.T) != baseline).any()
    return failures.item()


def check_projections(net, *, thorough=False):
    # Test the resident allocations. A fresh allocation alone did not reproduce
    # the fault. Keep suspect buffers out of the allocator for this trial.
    held = []
    probes = {}
    tested = 0
    for name, layer in net.named_modules():
        if not isinstance(layer, Rotated) or not layer.fast:
            continue
        weight = layer.q
        k = weight.size(1)
        if k not in probes:
            rng = torch.Generator(device=weight.device).manual_seed(416)
            probes[k] = torch.randint(-127, 128, (7728, k), dtype=torch.int8,
                                      device=weight.device, generator=rng)
        q = probes[k]
        tested += 1
        # Revisit the first observed failure with the full token count.
        known = name == "transformer_blocks.15.img_mlp.net.2"
        full = known or thorough
        failures = inconsistent(q if full else q[:2048], weight, 24 if full else 5)
        if not failures and (not known or thorough):
            continue
        print("probe relocation", name, failures, flush=True)
        if len(held) >= 8:
            raise RuntimeError("Too many suspect projections")
        held.append(weight)
        replacement = weight.clone()
        if not torch.equal(replacement, weight) or inconsistent(q, replacement, 24):
            raise RuntimeError(f"Unstable replacement for {name}")
        layer.q = replacement
    print("checked projections", tested, "relocated", len(held), flush=True)
    return held
