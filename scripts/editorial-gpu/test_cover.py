"""Offline batch validation. Never imports torch or calls a GPU."""
import json
from pathlib import Path
import tempfile
import unittest

from cover import batch, publish


class CoverTests(unittest.TestCase):
    def test_publish_requires_complete_output(self):
        with tempfile.TemporaryDirectory() as tmp:
            run = Path(tmp)
            for name in ("load.json", "cover-0.avif", "timing-0.json"):
                with self.assertRaises(ValueError):
                    publish(run, 1, "revision")
                self.assertFalse((run / ".complete").exists())
                (run / name).write_bytes(b"ok")
            with self.assertRaises(ValueError):
                publish(run, 2, "revision")
            publish(run, 1, "revision")
            self.assertEqual((run / ".complete").read_text(), "revision")
            self.assertFalse((run / ".complete.tmp").exists())

    def test_batch(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            jobs = home / "jobs"
            jobs.mkdir()
            key = "a"*32
            path = jobs / (key+".json")
            for invalid in [[], ["x"], ["example text"]*13, [None], {}, ["a"*901]]:
                path.write_text(json.dumps(invalid))
                with self.assertRaises(ValueError):
                    batch(home,key)
            path.write_text('["checkout speed"]')
            self.assertEqual(batch(home,key),(key,["checkout speed"]))
            (home / "results" / key).mkdir(parents=True)
            with self.assertRaises(ValueError):
                batch(home,key)
            with self.assertRaises(ValueError):
                batch(home,"../jobs/"+key)

    def test_profile_is_metadata_and_never_part_of_prompt(self):
        from cover import job
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            (home/"jobs").mkdir()
            key = "b"*32
            path = home/"jobs"/(key+".json")
            briefs = ["a small shop"]*6
            for profile in ["z","base"]:
                path.write_text(json.dumps(dict(profile=profile,briefs=briefs)))
                self.assertEqual(job(home,key),(key,profile,0,briefs))
            path.write_text(json.dumps(dict(profile="z",briefs=briefs*2)))
            self.assertEqual(len(job(home,key)[3]),12)
            for invalid in [dict(profile="../z",briefs=briefs),dict(profile="edit",briefs=briefs),
                            dict(profile="z",briefs=briefs,steps=500),dict(profile="flux",briefs=briefs)]:
                path.write_text(json.dumps(invalid))
                with self.assertRaises(ValueError):
                    job(home,key)

    def test_summary_excludes_incomplete_and_separates_load(self):
        from summarize import summarize
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            with self.assertRaises(ValueError):
                summarize(root)
            (root/".complete").touch()
            (root/"load.json").write_text(json.dumps(dict(profile="z",seconds=4,
                stages_s={"imports_and_cuda":1},peak_allocated_mib=13)))
            for i, seconds in enumerate([3, 1]):
                (root/f"timing-{i}.json").write_text(json.dumps(dict(profile="z",width=1280,
                    height=720,seconds=seconds,stream_ms={"transformer":[350,300]},
                    validate_avif_ms=100,allocated_mib=12,reserved_mib=15,bytes=100)))
            report=summarize(root)
            self.assertEqual(report["measured_stages_s"],9.2)
            self.assertEqual(report["warm_mean_s"],1)
            self.assertEqual(report["peak_allocated_mib"],13)
            self.assertEqual(report["stream_mean_ms"]["transformer"],650)
