import json
from pathlib import Path
import tempfile
import unittest

import edit_int8 as cache


class SnapshotTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.directory = cache.folder(self.root, 8)
        self.directory.mkdir(parents=True)
        self.profile = {"steps": 8, "group": 128}
        self.lock = self.root / "lock"
        self.manifest = self.directory / "manifest.json"
        self.parts = [self.directory / cache.filename(i) for i in range(61)]
        for p in self.parts:
            p.write_bytes(b"fixture")
        self.manifest.write_text(json.dumps(dict(profile=self.profile, chunks=[
            dict(size=7, sha256=cache.digest(p)) for p in self.parts])))
        self.lock.write_text(cache.digest(self.manifest) + "\n")

    def test_profile_and_lock(self):
        snap = cache.select(self.directory, self.profile, self.lock)
        self.assertEqual(len(snap["chunks"]), 61)
        for steps in (4, 40):
            with self.assertRaises(ValueError):
                cache.select(self.directory, dict(self.profile, steps=steps), self.lock)
        self.manifest.write_text("{}")
        with self.assertRaises(ValueError):
            cache.select(self.directory, self.profile, self.lock)

    def test_incomplete_or_link(self):
        self.parts[7].write_bytes(b"short")
        with self.assertRaises(ValueError):
            cache.select(self.directory, self.profile, self.lock)
        self.parts[7].unlink()
        self.parts[7].symlink_to(self.parts[8])
        with self.assertRaises(ValueError):
            cache.select(self.directory, self.profile, self.lock)

    def test_same_size_corruption(self):
        manifest = cache.select(self.directory, self.profile, self.lock)
        self.assertEqual(self.parts[8], cache.verified_chunk(self.directory, manifest, 8))
        self.parts[8].write_bytes(b"changed")
        with self.assertRaises(ValueError):
            cache.verified_chunk(self.directory, manifest, 8)

    def test_unknown_profile_and_symlink_lock(self):
        with self.assertRaises(ValueError):
            cache.folder(self.root, 12)
        link = self.root / "other"
        link.symlink_to(self.lock)
        with self.assertRaises(ValueError):
            cache.select(self.directory, self.profile, link)


class BufferTests(unittest.TestCase):
    def test_bad_buffer_quarantined_or_rejected(self):
        try:
            import torch
        except ImportError:
            self.skipTest("requires Red torch")
        from unittest.mock import patch

        class Packed(torch.nn.Module):
            def __init__(self):
                super().__init__()
                self.shape = (4, 128)
                self.weight = torch.ones(self.shape, dtype=torch.int8)

        calls = 0

        def multiply(left, right):
            nonlocal calls
            calls += 1
            return torch.tensor([int(calls == 2)])

        block = Packed()
        held = []
        first = block.weight
        with patch.object(torch, "_int_mm", side_effect=multiply):
            cache.protect(block, Packed, {}, held)
        self.assertIs(first, held[0])
        self.assertIsNot(first, block.weight)
        self.assertTrue(torch.equal(first, block.weight))
        with patch.object(torch, "_int_mm", side_effect=[torch.tensor([i]) for i in range(50)]):
            with self.assertRaises(RuntimeError):
                cache.protect(block, Packed, {}, [])


class DeltaTests(unittest.TestCase):
    def setUp(self):
        try:
            import torch
        except ImportError:
            self.skipTest("requires Red torch")
        self.t = torch

    def test_roundtrip_all_signed_byte_pairs(self):
        t = self.t
        v = t.arange(-128, 128, dtype=t.int8)
        ref = {"w": v[:, None].expand(256, 256).contiguous(),
               "table": t.zeros((8, 2), dtype=t.bfloat16)}
        target = {"w": ref["w"].T.contiguous(),
                  "table": t.ones((40, 2), dtype=t.bfloat16)}
        encoded = cache.transform(target, ref, decode=False)
        out = cache.transform(encoded, ref, decode=True)
        for k, v in target.items():
            self.assertTrue(t.equal(out[k], v))
        for bad in (encoded["w"][:-1], t.cat([encoded["w"], encoded["w"]])):
            with self.assertRaises(ValueError):
                cache.transform(dict(encoded, w=bad), ref, decode=True)

    def test_invalid_layout(self):
        t = self.t
        ref = {"w": t.ones(5, dtype=t.int8)}
        for bad in ({}, {"w": t.ones(4, dtype=t.int8)}, {"w": t.ones(5)}):
            with self.assertRaises(ValueError):
                cache.transform(bad, ref, decode=False)

    def test_no_delta_chains(self):
        with self.assertRaises(ValueError):
            cache.base_info(Path("/tmp/unused"), {"steps": 8})

    def test_complete_snapshot_export(self):
        from types import SimpleNamespace
        from unittest.mock import patch
        from safetensors.torch import load_file
        t = self.t

        class Packed(t.nn.Module):
            def __init__(self):
                super().__init__()
                self.register_buffer("weight",t.randint(-128, 128, (2, 128), dtype=t.int8))
                self.register_buffer("scale", t.randn(2, 1, dtype=t.bfloat16))

        class Table(t.nn.Module):
            def __init__(self):
                super().__init__()
                self.register_buffer("values", t.zeros(8, 2, 1, dtype=t.bfloat16))

        net = t.nn.Module()
        net.register_buffer("shared", t.ones(4, dtype=t.bfloat16))
        net.transformer_blocks = t.nn.ModuleList([
            t.nn.Sequential(*[Packed() for _ in range(12)], Table(), Table())
            for _ in range(60)
        ])
        with tempfile.TemporaryDirectory() as tmp, patch.object(
            cache.shutil, "disk_usage", return_value=SimpleNamespace(free=100 << 30)
        ):
            root = Path(tmp)
            (root / "models").mkdir()
            snapshots = {}
            for steps in (8, 4, 40):
                directory = cache.folder(root, steps)
                profile = dict(steps=steps, adapter=cache.ADAPTER[steps])
                for block in net.transformer_blocks:
                    block[3].weight.add_(31)
                    block[12].values = t.ones(steps, 2, 1, dtype=t.bfloat16)
                    block[13].values = t.zeros(steps, 2, 1, dtype=t.bfloat16)
                scheduler = SimpleNamespace(timesteps=t.arange(steps))
                cache.write(directory, profile, net, Packed, Table, scheduler)
                lock = cache.digest(directory / "manifest.json")
                manifest = cache.validate(directory, profile, lock)
                snapshots[steps] = (directory, manifest, {k:v.clone() for k,v in net.state_dict().items()})
                if steps == 8:
                    self.assertNotIn("delta", manifest)
                    continue
                base = cache.base_info(directory, profile, manifest["delta"])
                for i in (1, 60):
                    data = load_file(cache.verified_chunk(directory, manifest, i))
                    restored = cache.transform(data, cache.shared_chunk(base, i), decode=True)
                    prefix = f"transformer_blocks.{i-1}."
                    self.assertTrue(t.equal(restored[prefix+"3.weight"], net.transformer_blocks[i-1][3].weight))
                    self.assertEqual(restored[prefix+"12.values"].shape[0], steps)
                with self.assertRaises(ValueError):
                    cache.base_info(directory, profile, "0"*64)

            from hot_weights import update
            folder, info, _ = snapshots[8]
            shared = {}
            for i in range(1,61):
                data = load_file(cache.verified_chunk(folder,info,i))
                shared[i] = {k:v for k,v in data.items() if v.dtype != t.int8}
            old, prev, _ = snapshots[40]
            for n in (4,8,40,8,4,40):
                dest, manifest, expected = snapshots[n]
                update(net,shared,old,prev,dest,manifest)
                for k,v in net.state_dict().items():
                    self.assertTrue(t.equal(v,expected[k]), k)
                old,prev = dest,manifest
