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

    def test_batch_is_complete_ordered_and_bounded(self):
        from edit_bench import suite_inputs

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            folder = root / "jobs/edit-suite"
            folder.mkdir(parents=True)
            for i in range(12, 0, -1):
                src = folder / f"{i:02}.avif"
                src.write_bytes(b"fixture")
                prompt = src.with_suffix(".txt")
                prompt.write_text(f"Test case {i}")
            self.assertEqual(
                [p for _, p in suite_inputs(root)],
                [f"Test case {i}" for i in range(1, 13)],
            )
            for invalid in ("", "one\ntwo three", "a" * 901):
                prompt.write_text(invalid)
                with self.assertRaises(ValueError):
                    suite_inputs(root)
            prompt.write_text("Test case 1")
            last = folder / "12.avif"
            last.write_bytes(b"a" * (2097152 + 1))
            with self.assertRaises(ValueError):
                suite_inputs(root)
            last.unlink()
            with self.assertRaises(ValueError):
                suite_inputs(root)
            last.symlink_to(src)
            with self.assertRaises(ValueError):
                suite_inputs(root)
            folder.rename(folder.with_name("inputs"))
            folder.symlink_to("inputs")
            with self.assertRaises(ValueError):
                suite_inputs(root)

    def test_text_block_and_shared_conditions(self):
        from unittest.mock import patch

        from edit_bench import condition_files, signature, suite_inputs

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for i in range(1, 17):
                folder = root / "jobs" / ("edit-suite" if i <= 12 else "edit-text")
                folder.mkdir(parents=True, exist_ok=True)
                src = folder / f"{i:02}.avif"
                src.write_bytes(bytes([i]))
                src.with_suffix(".txt").write_text(f"Test text {i}")
            rows = suite_inputs(root)
            self.assertEqual(len(rows), 16)
            self.assertEqual(suite_inputs(root, text_only=True), rows[12:])

            def finish(name, subset):
                out = root / "results" / name
                out.mkdir(parents=True, exist_ok=True)
                (out / ".complete").write_text(signature("r1", subset))
                for i in range(len(subset)):
                    (out / f"condition-{i}.safetensors").touch()

            finish("suite8", rows[:12])
            with patch("edit_bench.subprocess.run") as run:
                with self.assertRaises(FileNotFoundError):
                    condition_files(root, "r1", rows, True)
                run.assert_not_called()
                run.side_effect = lambda *a, **k: finish("text8", rows[12:])
                files = condition_files(root, "r1", rows, False)
                run.assert_called_once()
            self.assertEqual(len(files), 16)
            self.assertEqual(files[12].parent.name, "text8")
            for changed in [rows[::-1], rows[:12] + rows[12:][::-1]]:
                with self.assertRaises(ValueError):
                    condition_files(root, "r1", changed, True)
            finish("suite8", rows)
            files = condition_files(root, "r1", rows, True)
            self.assertEqual(files[-1].parent.name, "suite8")
            files[-1].unlink()
            files[-1].symlink_to(files[0])
            with self.assertRaises(ValueError):
                condition_files(root, "r1", rows, True)
            src.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "Inputs changed"):
                condition_files(root, "r1", rows, True)
