import json
from pathlib import Path
import tempfile
import unittest

from compare_trial import compare, load


class TraceTests(unittest.TestCase):
    def test_find_first_difference(self):
        a = {"input": {"rgb": "a"}, "step_1": {"latent": "b"}, "output": {"rgb": "c"}}
        self.assertIsNone(compare(a, a)["first"])
        changed = dict(a, step_1={"latent": "d"}, output={"rgb": "e"})
        self.assertEqual(compare(a, changed), {"first": "step_1", "fields": ["latent"]})
        with self.assertRaises(ValueError):
            compare(a, {"input": a["input"]})

    def test_fail_closed(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            with self.assertRaises(ValueError):
                load(path, 8)
            (path / ".complete").touch()
            row = json.dumps(dict(case=1, stage="input", seed=416)) + "\n"
            for lines in (row, row*2):
                (path / "trace.jsonl").write_text(lines)
                with self.assertRaises(ValueError):
                    load(path, 8)

    def test_full_run_and_repeated_seed(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            (path / ".complete").touch()
            rows = []
            for i in range(1, 18):
                h = f"{7 if i == 17 else i:064x}"
                rows.append(dict(case=i, stage="input", seed=422 if i == 17 else 415+i,
                                 rgb=h, prompt_embeds=h, prompt_embeds_mask=h))
                rows.append(dict(case=i, stage="initial", hidden=h))
                rows.extend(dict(case=i, stage=f"step_{s}", latent=h) for s in range(1, 9))
                (path / f"{i:02}.avif").write_bytes(h.encode())
            for i in range(1, 18):
                h = f"{7 if i == 17 else i:064x}"
                rows.append(dict(case=i, stage="output", pixels=h, rgb=h))

            def read(entries):
                (path / "trace.jsonl").write_text("\n".join(map(json.dumps, entries)))
                return load(path, 8)

            run = read(rows)
            self.assertIsNone(compare(run[7], run[17])["first"])
            (path / "17.avif").write_bytes(b"changed")
            self.assertEqual(compare(run[7], read(rows)[17])["first"], "avif")
            for broken in (rows[:-1], rows + rows[-1:], [dict(rows[0], seed=417)] + rows[1:]):
                with self.assertRaises(ValueError):
                    read(broken)
