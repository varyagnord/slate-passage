import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import model_cache as cache


class CacheTests(unittest.TestCase):
    def test_incomplete_cache_never_mixed(self):
        with tempfile.TemporaryDirectory() as home:
            root = Path(home) / "z/revision"
            src = root / "transformer"
            src.mkdir(parents=True)
            self.assertEqual(cache.layout(root), src)
            dst = Path(home) / "z-bf16-revision"
            dst.mkdir()
            with self.assertRaises(ValueError):
                cache.layout(root)
            files = {f"{i}.json": [1, "test"] for i in range(5)}
            for name in files:
                (src / name).touch()
                (dst / name).write_bytes(b"x")
            marker = dst / ".ready"
            patch_file = patch.object(
                cache, "__file__", str(root.parent / "model_cache.py")
            )
            patch_file.start()
            self.addCleanup(patch_file.stop)
            marker.write_text(json.dumps({"revision": "revision", "files": files}))
            (root.parent / "z-bf16.lock.json").write_bytes(marker.read_bytes())
            self.assertEqual(cache.layout(root), dst)
            (dst / "0.json").unlink()
            (dst / "0.json").symlink_to(dst / "1.json")
            with self.assertRaises(ValueError):
                cache.layout(root)

    def test_pressure(self):
        with patch.object(cache, "available", return_value=100):
            self.assertEqual(cache.stop_reason(False, 0), "memory")
        with (
            patch.object(cache, "available", return_value=16000),
            patch.object(cache, "psi", return_value=10),
        ):
            self.assertEqual(cache.stop_reason(False, 0), "pressure")

    def test_bounds_and_preemption(self):
        with tempfile.TemporaryDirectory() as folder:
            f = Path(folder) / "model"
            with f.open("wb") as stream:
                stream.truncate(9 * cache.MIB)
            with (
                patch.object(cache, "resident", return_value=bytes(2400)),
                patch.object(cache, "idle", return_value=False),
                patch.object(cache, "stop_reason", return_value=None),
                patch.object(cache.os, "pread", wraps=cache.os.pread) as read,
            ):
                cache.prime([f], 10, 1000, background=True)
                read.assert_not_called()
                cache.prime([f], 8, 1000)
                self.assertEqual(read.call_count, 1)
                self.assertEqual(read.call_args.args[1:], (8 * cache.MIB, 0))

    def test_no_read_for_resident_file(self):
        with tempfile.TemporaryDirectory() as folder:
            f = Path(folder) / "file"
            f.write_bytes(b"test")
            with (
                patch.object(cache, "stop_reason", return_value=None),
                patch.object(cache.os, "pread") as read,
            ):
                cache.prime([f], 1, 1000)
                read.assert_not_called()

    def test_preheat_budget_and_busy_slot(self):
        with self.assertRaises(ValueError):
            cache.background(999999)
        with patch.object(cache, "WINDOW") as flag:
            flag.exists.return_value = True
            self.assertEqual(cache.stop_reason(True, 0), "generation")

    def test_rotation_never_evicts_gguf(self):
        with tempfile.TemporaryDirectory() as home:
            p = Path(home) / "model.safetensors"
            p.write_bytes(b"abcd")
            with patch.object(cache.os, "posix_fadvise") as advise:
                cache.release([p, cache.GGUF])
                advise.assert_called_once()
                self.assertEqual(advise.call_args.args[3], cache.os.POSIX_FADV_DONTNEED)

class SwapTests(unittest.TestCase):
    def test_first_swapped_page_stops_reading(self):
        with patch.object(cache, "available",return_value=32000),patch.object(
            cache, "psi",return_value=0),patch.object(cache, "swapout",return_value=101):
            self.assertEqual(cache.stop_reason(False,100),"pressure")

class SwapGuardTests(unittest.TestCase):
    def test_new_swap_writes_stop_both_prefetch_modes(self):
        with (
            patch.object(cache, "available", return_value=24000),
            patch.object(cache, "psi", return_value=0),
            patch.object(cache, "swapout", return_value=101),
            patch.object(cache, "WINDOW", Path("/nonexistent/miro-test")),
            patch.object(cache, "ROOT", Path("/nonexistent/miro-test")),
        ):
            for background in (True, False):
                self.assertEqual(cache.stop_reason(background,100), "pressure")
                self.assertIsNone(cache.stop_reason(background,101))


class TrialCacheTests(unittest.TestCase):
    def test_release_inactive_encoder_only_when_needed(self):
        with tempfile.TemporaryDirectory() as home:
            root = Path(home).resolve()
            window = root / "window"
            window.touch()
            pending = root / "jobs/pending.json"
            pending.parent.mkdir()
            shard = root / "models/z/rev/text_encoder/model.safetensors"
            shard.parent.mkdir(parents=True)
            shard.touch()
            (shard.parent / "other.safetensors").symlink_to(shard)
            with (patch.object(cache, "ROOT", root), patch.object(cache, "WINDOW", window),
                  patch.object(cache, "GGUF", shard), patch.object(cache, "VISION", shard),
                  patch.object(cache, "cached_mib", return_value=0),
                  patch.object(cache, "stop_reason", return_value=None) as reason,
                  patch.object(Path, "read_text", return_value="MemFree: 100 kB") as info,
                  patch.object(cache, "release") as release):
                cache.reserve_trial_cache(0)
                release.assert_called_once_with([shard])
                release.reset_mock()
                info.return_value = "MemFree: 9999999 kB"
                cache.reserve_trial_cache(0)
                info.return_value = "MemFree: 100 kB"
                pending.touch()
                cache.reserve_trial_cache(0)
                pending.unlink()
                reason.return_value = "pressure"
                cache.reserve_trial_cache(0)
                reason.return_value = None
                window.unlink()
                cache.reserve_trial_cache(0)
                release.assert_not_called()
