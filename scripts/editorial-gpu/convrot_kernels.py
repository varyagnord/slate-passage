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
def _gemm(Q, W, U, V, B, Y, M, N: tl.constexpr, K: tl.constexpr,
          BM: tl.constexpr, BN: tl.constexpr, BK: tl.constexpr):
    # One program owns the entire reduction for one tile. No atomics, split K
    # or intermediate conversion to floating point. Worst case 12288*128**2
    # fits in signed int32. W is stored as contiguous [N,K].
    pid = tl.program_id(0)
    rows = tl.cdiv(M, BM)
    cols = N // BN
    group = pid // (8 * cols)
    first = group * 8
    height = tl.minimum(rows - first, 8)
    within = pid % (8 * cols)
    i = (first + within % height) * BM + tl.arange(0, BM)
    j = (within // height) * BN + tl.arange(0, BN)
    k = tl.arange(0, BK)
    left = Q + (i % M)[:, None] * K + k[None, :]
    right = W + j[None, :] * K + k[:, None]
    acc = tl.full((BM, BN), 0, tl.int32)
    for _ in range(K // BK):
        acc = tl.dot(tl.load(left), tl.load(right), acc, out_dtype=tl.int32)
        left += BK
        right += BK
    mult = tl.load(U + i, mask=i < M, other=0.)[:, None] * tl.load(V + j)[None, :]
    y = (acc.to(tl.float32) * mult).to(tl.bfloat16)
    if B is not None:
        y = y + tl.load(B + j)[None, :]
    tl.store(Y + i[:, None] * N + j[None, :], y, mask=i[:, None] < M)


def project(q, weight, scales, scale, bias, out):
    m, k = q.shape
    n = weight.shape[0]
    bm = 128 if m >= 1024 else 64
    bn = 128
    grid = (triton.cdiv(m, bm) * (n // bn),)
    _gemm[grid](q, weight, scales, scale, bias, out, m, n, k, bm, bn, 64,
                num_warps=4, num_stages=3)
    return out


def linear(x, weight, scale, bias):
    k, n = x.size(-1), weight.size(0)
    if (x.dtype != torch.bfloat16 or not x.is_contiguous()
            or (k,n) not in ((3072,3072), (3072,12288), (12288,3072))
            or weight.shape != (n,k) or weight.dtype != torch.int8
            or scale.shape != (n,1) or scale.dtype != torch.float32
            or (bias is not None and (bias.shape != (n,) or bias.dtype != x.dtype))
            or any(t.device != x.device or not t.is_contiguous()
                   for t in (weight, scale, bias) if t is not None)):
        raise ValueError("Unsupported activation layout")
    m = x.numel() // k
    if not 0 < m <= 65536:
        raise ValueError("Unexpected token count")
    q = torch.empty((m, k), device=x.device, dtype=torch.int8)
    scales = torch.empty(m, device=x.device, dtype=torch.float32)
    _pack[(m,)](x, q, scales, k, triton.next_power_of_2(k))
    return project(q, weight, scales, scale, bias, x.new_empty((*x.shape[:-1], n)))
