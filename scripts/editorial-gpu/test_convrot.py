"""Small shape tests, no network or checkpoint download."""
import importlib.util
import unittest


@unittest.skipUnless(importlib.util.find_spec("torch") and importlib.util.find_spec("safetensors"),
                     "requires the offline Red environment")
class ConvRotTests(unittest.TestCase):
    def setUp(self):
        import torch
        import convrot

        self.torch = torch
        self.cv = convrot
        torch.manual_seed(416)

    def test_basis_and_adapter(self):
        torch = self.torch
        h = self.cv.basis("cpu", torch.float32)
        self.assertTrue(torch.equal(h @ h.T, torch.eye(256)))
        self.assertEqual(h[0, :4].tolist(), [1/16, 1/16, 1/16, -1/16])
        x = torch.randn(2, 5, 512)
        q = torch.randint(-127, 128, (16, 512), dtype=torch.int8)
        scale = torch.rand(16, 1) / 1000
        down, up = torch.randn(4, 512), torch.randn(16, 4)
        bias = torch.randn(16)
        model = self.cv.Rotated(q, scale, bias, h, (down, up, .125))
        weight = ((q * scale).view(16, 2, 256) @ h.T).flatten(1)
        expected = x @ (weight + (up @ down) * .125).T + bias
        torch.testing.assert_close(model(x), expected, atol=2e-5, rtol=2e-5)

    def test_reject_ambiguous_scales(self):
        t = self.torch
        with self.assertRaises(ValueError):
            self.cv.Rotated(t.zeros(256, 256, dtype=t.int8), t.ones(256), None, None)

    def test_cuda(self):
        t = self.torch
        if not t.cuda.is_available():
            self.skipTest("CUDA required")
        import convrot_kernels as kernels

        for m, k, n in [(35,3072,3072), (64,3072,12288), (64,12288,3072)]:
            x = t.randn(m, k, dtype=t.bfloat16, device="cuda")
            x[0].zero_()
            w = t.randint(-127, 128, (n,k), dtype=t.int8, device="cuda")
            scale = t.rand(n, 1, device="cuda") * .001
            sx = (x.abs().amax(dim=1, keepdim=True).float()/127).clamp(min=1e-30)
            q = (x/sx.bfloat16()).round().clamp(-128,127).to(t.int8)
            # Products and sums fit exactly in FP32 for these random test vectors.
            expected = ((q.float() @ w.float().T) * (sx * scale.T)).bfloat16()
            t.testing.assert_close(kernels.linear(x, w, scale, None), expected, rtol=0, atol=0)
