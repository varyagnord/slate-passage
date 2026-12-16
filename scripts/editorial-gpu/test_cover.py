"""Offline batch validation. Never imports torch or calls a GPU."""
import json
from pathlib import Path
import tempfile
import unittest

from cover import batch


class CoverTests(unittest.TestCase):
    def test_batch(self):
        with tempfile.TemporaryDirectory() as tmp:
            home = Path(tmp)
            jobs = home / "jobs"
            jobs.mkdir()
            key = "a"*32
            path = jobs / (key+".json")
            for invalid in [[], ["x"], ["example text"]*7, [None], {}, ["a"*901]]:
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
