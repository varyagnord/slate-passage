import json
import tempfile
import unittest
from pathlib import Path

from edit_bench import validate


class EditBenchTests(unittest.TestCase):
    def test_require_known_profile_ready_revision_and_bounded_local_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            model = root / "models/edit/r1"
            model.mkdir(parents=True)
            (root / "models/.runtime").touch()
            (root / "bin").mkdir()
            (root / "bin/models.lock.json").write_text(
                json.dumps([{"profile": "edit", "revision": "r1"}])
            )
            (root / "jobs").mkdir()
            for name in ("edit8", "edit16"):
                src = root / "jobs" / (name + ".avif")
                cmd = src.with_suffix(".txt")
                src.write_bytes(b"test")
                cmd.write_text("Yellow van")
                (model / ".ready").write_text("r0")
                with self.assertRaises(RuntimeError):
                    validate(root, [name])
                (model / ".ready").write_text("r1")
                self.assertEqual(validate(root, [name, "--check"])[2], "Yellow van")
                for bad in ([name, "--extra"], ["../jobs/" + name], ["edit4"], []):
                    with self.assertRaises(ValueError):
                        validate(root, bad)
                cmd.write_text("a" * 901)
                with self.assertRaises(ValueError):
                    validate(root, [name])
                cmd.unlink()
                cmd.symlink_to(src)
                with self.assertRaises(ValueError):
                    validate(root, [name])

    def test_prefetch_stops_at_boundary(self):
        from edit_bench import ahead, touch

        with tempfile.TemporaryDirectory() as tmp:
            sample = Path(tmp) / "bytes"
            sample.write_bytes(b"small file")
            with ahead(sample) as advance:
                advance(5)
                advance(10**8)
            with sample.open("rb") as f, self.assertRaises(OSError):
                touch(f.fileno(), 0, 11)
