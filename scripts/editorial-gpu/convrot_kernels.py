"""Experimental CUDA path, 3090 only. Grouped basis is applied by the caller."""
import torch
import triton
import triton.language as tl


@triton.jit
def _pack(X, Q, S, K: tl.constexpr, BLOCK: tl.constexpr):
    row = tl.program_id(0)
    cols = tl.arange(0, BLOCK)
    pos = row * K + cols
    x = tl.load(X + pos, mask=cols < K, other=0.0).to(tl.float32)
    scale = tl.maximum(tl.max(tl.abs(x), axis=0) / 127., 1e-30)
    tl.store(S + row, scale)
    # Match the reference BF16 division before rounding to nearest even.
    y = (x / scale.to(tl.bfloat16).to(tl.float32)).to(tl.bfloat16).to(tl.float32)
    rounded = tl.inline_asm_elementwise("cvt.rni.s32.f32 $0, $1;", constraints="=r,f",
                                        args=[y], dtype=tl.int32, is_pure=True, pack=1)
    tl.store(Q + pos, tl.maximum(-128, tl.minimum(127, rounded)), mask=cols < K)


@triton.jit
def _unpack(A, U, V, B, Y, N: tl.constexpr, D: tl.constexpr):
    row = tl.program_id(0)
    col = tl.program_id(1) * D + tl.arange(0, D)
    pos = row * N + col
    mult = tl.load(U + row) * tl.load(V + col)
    acc = tl.load(A + pos).to(tl.float32)
    y = (acc * mult).to(tl.bfloat16)
    if B is not None:
        y = y + tl.load(B + col)
    tl.store(Y + pos, y)


def linear(x, weight, scale, bias):
    k, n = x.size(-1), weight.size(0)
    if x.dtype != torch.bfloat16 or not x.is_contiguous() or n % 512 or k not in (3072, 12288):
        raise ValueError("Unsupported activation layout")
    m = x.numel() // k
    padded = ((m + 31) // 32) * 32
    q = torch.empty((padded, k), device=x.device, dtype=torch.int8)
    q[m:].zero_()
    scales = torch.empty(m, device=x.device, dtype=torch.float32)
    _pack[(m,)](x, q, scales, k, triton.next_power_of_2(k))
    acc = torch._int_mm(q, weight.T)
    out = x.new_empty((*x.shape[:-1], n))
    _unpack[(m, n // 512)](acc, scales, scale, bias, out, n, 512)
    return out
