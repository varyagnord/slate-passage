"""Private, sequential GPU window. No requests, embeddings or model outputs in cache."""

import edit_int8 as pack


def blocks(module, limit):
    import torch
    # Keep buffers and tied parameters on GPU. Park large independent tensors only.
    total = 0
    chosen = []
    for tensor in list(module.parameters()) + list(module.buffers()):
        if tensor.nbytes < 2 << 20 or not tensor.is_contiguous():
            continue
        if not tensor.is_cuda or tensor.device.index != 0:
            raise ValueError("Unexpected placement")
        chosen.append(tensor)
        total += tensor.nbytes
        if total >= limit:
            break
    if total < limit:
        raise ValueError("Insufficient weights to stage")
    return chosen


def exchange(outgoing, incoming, arena):
    """Reuse a single CPU allocation, uploading overlapping ranges before reuse."""
    import torch
    torch.cuda.synchronize()
    cursor = saved = 0
    it = iter(incoming)
    for tensor in outgoing:
        end = cursor + tensor.nbytes
        while saved < end:
            other = next(it, None)
            if other is None:
                break
            if other.data_ptr() != arena.data_ptr() + saved:
                raise RuntimeError("Lost staging range")
            saved += other.nbytes
            other.data = other.data.cuda()
        view = arena[cursor:end].view(tensor.dtype).view_as(tensor)
        view.copy_(tensor)
        tensor.data = view
        cursor = end
    for other in it:
        other.data = other.data.cuda()
    torch.cuda.empty_cache()


class Weights:
    def __init__(self):
        self.encoder = self.net = self.profile = None
        self.base = {}

    def encode(self):
        exchange(self.dit, self.vl, self.arena)
        return self.encoder

    def park(self, encoder):
        if self.encoder is None:
            self.encoder = encoder
            self.vl = blocks(encoder, 12288 << 20)
            import torch
            self.arena = torch.empty(sum(t.nbytes for t in self.vl), dtype=torch.uint8, device="cpu")
            exchange(self.vl, [], self.arena)
        else:
            exchange(self.vl, self.dit, self.arena)
        for obj in (encoder, encoder.model):
            if hasattr(obj, 'rope_deltas'):
                obj.rope_deltas = None

    def remember(self, net, directory, manifest):
        self.net = net
        self.dit = blocks(net, 11520 << 20)
        if sum(t.nbytes for t in self.dit) > self.arena.nbytes:
            raise RuntimeError("Staging limit exceeded")
        self.profile = directory, manifest

    def switch(self, directory, manifest, scheduler):
        import torch
        old, prev = self.profile
        if (scheduler.timesteps.tolist() != manifest['schedule']
                or manifest['torch'] != str(torch.__version__)):
            raise ValueError("Invalid schedule")
        if old == directory:
            if manifest != prev:
                raise ValueError("Profile changed")
            return self.net
        update(self.net, self.base, old, prev, directory, manifest)
        self.profile = directory, manifest
        return self.net


def update(net, base, old, prev, directory, manifest):
    """In-place INT8 addition modulo 256. Any failure terminates the worker."""
    import torch
    from safetensors.torch import load_file
    from concurrent.futures import ThreadPoolExecutor

    def identity(folder, data):
        return data.get("delta") or pack.digest(folder/"manifest.json")

    if identity(old, prev) != identity(directory, manifest):
        raise ValueError("No common base")
    n = manifest["profile"]["steps"]
    state = net.state_dict(keep_vars=True)

    def chunk(i):
        if not i:
            return {}, load_file(pack.verified_chunk(directory, manifest, i))
        before = load_file(pack.verified_chunk(old, prev, i)) if "delta" in prev else {}
        after = load_file(pack.verified_chunk(directory, manifest, i)) if "delta" in manifest else base[i]
        diff = {}
        values = {}
        prefix = f"transformer_blocks.{i-1}."
        for k, v in state.items():
            if not k.startswith(prefix):
                continue
            if v.dtype != torch.int8:
                values[k] = after[k]
                continue
            a = pack.inflate(before[k], v) if before else None
            b = pack.inflate(after[k], v) if "delta" in manifest else None
            diff[k] = b if a is None else (-a if b is None else b.sub_(a))
        return diff, values

    seen = set()
    # Up to three decompressed blocks in flight. Submit a replacement only
    # after consuming a block to bound RSS regardless of GPU transfer time.
    from collections import deque
    with ThreadPoolExecutor(max_workers=3) as pool:
        pending = deque(pool.submit(chunk, i) for i in range(3))
        for i in range(61):
            diff, values = pending.popleft().result()
            for k, tensor in diff.items():
                state[k].add_(tensor.to(state[k].device))
                seen.add(k)
            for k, tensor in values.items():
                v = state[k]
                shape = (n, *v.shape[1:]) if k.endswith(".values") else v.shape
                if k in seen or tensor.dtype != v.dtype or tensor.shape != shape:
                    raise ValueError("Invalid switch layout")
                if k.endswith(".values"):
                    v.data = tensor.to(v.device, copy=True)
                else:
                    v.copy_(tensor)
                seen.add(k)
            del diff, values
            if i+3 < 61:
                pending.append(pool.submit(chunk, i+3))
    if seen != state.keys():
        raise ValueError("Incomplete switch")
