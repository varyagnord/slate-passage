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
