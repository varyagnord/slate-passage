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

    def test_full_sequence(self):
        t = self.torch
        if not t.cuda.is_available():
            self.skipTest("CUDA required")
        from convrot_kernels import project

        # Actual image token count at 1280x720, including the reference.
        for m,k,n in ((7728,12288,3072), (7728,3072,3072), (7728,3072,12288)):
            q = t.randint(-128,128,(m,k),device="cuda",dtype=t.int8)
            w = t.randint(-128,128,(n,k),device="cuda",dtype=t.int8)
            q[0].fill_(-128)
            w[0].fill_(-128)
            u = t.ones(m,device="cuda")
            v = t.ones((n,1),device="cuda")
            def run():
                return project(q,w,u,v,None,t.empty((m,n),device="cuda",dtype=t.bfloat16))
            baseline = run()
            for _ in range(12):
                self.assertTrue(t.equal(run(),baseline))
            a = t.tensor([0,1,127,128,129,m-2,m-1])
            b = t.tensor([0,1,63,127,128,n-2,n-1])
            expected = q[a].cpu().long() @ w[b].cpu().long().T
            t.testing.assert_close(baseline[a[:,None],b].cpu(),expected.float().bfloat16(),
                                   rtol=0,atol=0)
            del baseline, q, w

    def test_projection_guard(self):
        from unittest.mock import patch
        import trial_guard

        t = self.torch
        def fixture():
            return self.cv.Rotated(t.zeros((16, 256), dtype=t.int8),
                                   t.ones(16, 1), None, None, fast=True)

        with patch.object(trial_guard, "inconsistent", side_effect=[0, 1, 0]):
            net = t.nn.Sequential(fixture(), fixture())
            before = [layer.q for layer in net]
            held = trial_guard.check_projections(net)
            self.assertIs(net[0].q, before[0])
            self.assertIs(held[0], before[1])
            self.assertIsNot(net[1].q, before[1])
            self.assertTrue(t.equal(net[1].q, before[1]))
        with patch.object(trial_guard, "inconsistent", return_value=1):
            layer = fixture()
            old = layer.q
            with self.assertRaisesRegex(RuntimeError, "Unstable replacement"):
                trial_guard.check_projections(layer)
            self.assertIs(layer.q, old)
