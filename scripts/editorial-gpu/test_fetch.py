import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import fetch
import runtime


class DownloadTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for obj, key, value in [(fetch, 'ROOT', self.root), (fetch, 'RESERVE', 0),
                                (fetch.time, 'sleep', lambda seconds: None)]:
            p = patch.object(obj, key, value)
            p.start()
            self.addCleanup(p.stop)

    def test_interruption_and_replay(self):
        out = self.root / 'file'
        part = self.root / 'file.part'
        sha = hashlib.sha256(b'abcdef').hexdigest()
        part.write_bytes(b'wrong!')
        def curl(args, **kw):
            self.assertIn('--continue-at', args)
            with part.open('ab') as stream:
                stream.write(b'abc' if not stream.tell() else b'def')
        with patch.object(fetch.subprocess, 'run', side_effect=curl) as run:
            for _ in range(2):
                fetch.receive('https://example.org/file', out, 6, sha)
            self.assertEqual(run.call_count, 2)
        self.assertEqual(out.read_bytes(), b'abcdef')
        self.assertFalse(part.exists())

    def test_tensor(self):
        path = self.root / 'model.safetensors'
        plan = {'files': [[path.name, 0, '']]}
        header = json.dumps({'x': {'data_offsets': [0, 3]}}).encode()
        data = len(header).to_bytes(8, 'little') + header + b'abc'
        path.write_bytes(data)
        runtime.verify_snapshot(self.root, plan)
        path.write_bytes(data[:-1])
        with self.assertRaises(ValueError):
            runtime.verify_snapshot(self.root, plan)

    def test_missing_shard(self):
        path = self.root / 'model.safetensors.index.json'
        path.write_text('{"weight_map":{"x":"unknown.safetensors"}}')
        with self.assertRaises(ValueError):
            runtime.verify_snapshot(self.root, {'files': [[path.name, 0, '']]})

    def test_manifest(self):
        for plan in json.loads((fetch.BASE/'models.lock.json').read_text()):
            names = set()
            for name, size, sha in plan['files']:
                self.assertNotIn(name, names)
                names.add(name)
                self.assertGreater(size, 0)
                self.assertIn(len(sha), [40, 64])
                self.assertFalse(name.endswith(('.py', '.bin', '.pt', '.pkl')))
            self.assertIn('model_index.json', names)

class CompactTests(unittest.TestCase):
    def test_packed_boot_never_fetches_fp32(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            plan = dict(profile="z",revision="revision",model="model",
                        files=[("transformer/unused.safetensors",42,"x"),("vae/config.json",1,"y")])
            (root/"z-bf16.lock.json").write_text(json.dumps({"files":{"file.json":[1,"hash"]}}))
            with patch.object(fetch,"BASE",root),patch("model_cache.layout",return_value=root/"compact"),patch.object(
                fetch,"valid",return_value=True) as valid,patch.object(fetch,"receive") as read:
                fetch.ensure_snapshot(root,plan)
                self.assertEqual(read.call_count,1)
                self.assertEqual(read.call_args.args[1],root/"vae/config.json")
                valid.return_value=False
                with self.assertRaises(RuntimeError):
                    fetch.ensure_snapshot(root,plan)
                self.assertEqual(read.call_count,1)
