"""No host images, services, network or system files are used."""
from copy import deepcopy
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import patch

scope = runpy.run_path(str(Path(__file__).resolve().parents[2] / 'ops/spb/retain-images.py'))
prune = scope['prune']
repo = 'localhost/miropencart:'
live = 'b' * 64
old = 'a' * 64
stage = repo + 'stage-' + old[:16]
before = repo + 'before-' + old[:16]


def image(key, *names, created=100, busy=0):
    return dict(Id=key, Created=created, Containers=busy, Names=list(names))


class Retention(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.record = Path(temp.name) / 'record.json'
        self.rows = {live: image(live, scope['LIVE'], busy=2), old: image(old, before, stage)}
        self.removed = []
        self.after = lambda: None
        self.state = live
        self.enterContext(patch.dict(prune.__globals__, RECORD=self.record,
                                     podman=self.podman, snapshot=self.snapshot))
        self.ready = self.enterContext(patch.object(subprocess, 'run'))

    def snapshot(self):
        # Podman reports a row for each alias.
        return deepcopy([r for r in self.rows.values() for _ in r['Names']])

    def podman(self, *args):
        if args[0] == 'inspect':
            self.assertIn(args[1], ('miropencart', 'miropencart-monitor'))
            return 'true ' + self.state
        if args[:2] == ('image', 'inspect'):
            return next(k for k, r in self.rows.items() if args[2] in r['Names'])
        self.assertEqual(args[:2], ('rmi', '--no-prune'))
        self.assertEqual(len(args), 3)
        self.assertIn(args[2], (stage, before))
        self.rows[old]['Names'].remove(args[2])
        self.removed.append(args[2])
        if not self.rows[old]['Names']:
            del self.rows[old]
        self.after()
        return ''

    def test_tied_no_order_from_hash_or_row_order(self):
        pending = 'f' * 64
        self.rows[pending] = image(pending, repo + 'stage-' + pending[:16])
        self.rows['c' * 64] = image('c' * 64, repo + 'before-' + 'c' * 16)
        current, former, prepared, other = self.rows.values()
        for rows in ([prepared, former, current, other], [other, current, prepared, former]):
            self.assertEqual(list(scope['candidates'](rows, live, set(self.rows))),
                             [(old, [stage, before]), ('c' * 64, [repo + 'before-' + 'c' * 16])])

    def test_no_proof_or_protected(self):
        for row in (image(old, stage), image(old, stage, repo + 'before-merge42'),
                    image(old, stage, repo + 'before-' + 'd' * 16),
                    image(old, before, repo + 'pin-audit'), image(old, before, 'elsewhere:tag'),
                    image(old, before, busy=1), image(old, before, created=101)):
            with self.subTest(row=row):
                self.rows[old] = row
                prune(True, [live, live, old])
                self.assertEqual(self.removed, [])
        self.rows[old] = image(old, before)
        prune(True, [live, live])
        self.assertEqual(self.removed, [])

    def test_disagreeing_duplicates_fail_closed(self):
        for conflict in (image(old, before, stage, busy=1), image(old, before, stage, 'other:tag')):
            with self.assertRaises(RuntimeError):
                list(scope['candidates'](self.snapshot() + [conflict], live, {old}))

    def test_preview_busy_retry_and_no_replay_after_reimport(self):
        prune(False, [live, old])
        self.assertFalse(self.record.exists())
        self.rows[old]['Containers'] = 1
        prune(True, [live, old])
        self.assertEqual(self.removed, [])
        self.rows[old]['Containers'] = 0
        prune(True, None)
        self.assertEqual(self.removed, [stage, before])
        self.rows[old] = image(old, stage, before)
        prune(True, None)
        self.assertEqual(self.removed, [stage, before])
        self.assertEqual(json.loads(self.record.read_text()), [live])

    def test_import_cancels_pending_removal_under_switch_lock(self):
        reserve = runpy.run_path(str(Path(__file__).resolve().parents[2] /
                                      'ops/spb/image-zstd.py'))['reserve_stage']
        reserve(old, self.record)
        self.assertFalse(self.record.exists())
        self.record.write_text(json.dumps([live, old, 'c' * 64, old]))
        reserve(old, self.record)
        self.assertEqual(json.loads(self.record.read_text()), [live, 'c' * 64])
        prune(True, None)
        self.assertEqual(self.removed, [])
        self.record.write_text('{}')
        with self.assertRaises(ValueError):
            reserve(old, self.record)

    def test_partial_untag_rechecked_and_retryable(self):
        self.after = lambda: self.rows[old].update(Containers=1)
        with self.assertRaisesRegex(RuntimeError, 'Concurrent'):
            prune(True, [live, old])
        self.assertEqual(self.removed, [stage])
        self.after = lambda: None
        self.rows[old]['Containers'] = 0
        prune(True, None)
        self.assertEqual(self.removed, [stage, before])

    def test_stop_if_switch_or_pin_appears(self):
        self.after = lambda: setattr(self, 'state', 'd' * 64)
        with self.assertRaisesRegex(RuntimeError, 'Deployment'):
            prune(True, [live, old])
        self.state = live
        self.rows[old]['Names'].append(repo + 'pin-audit')
        prune(True, None)
        self.assertEqual(self.removed, [stage])

    def test_stale_record_malformed_record_and_unready(self):
        self.record.write_text(json.dumps(['d' * 64, old]))
        prune(True, None)
        for supplied in (['d' * 64, old], [live, old[:16]], [live, None], [], {}):
            with self.assertRaises(RuntimeError):
                prune(True, supplied)
        self.ready.side_effect = subprocess.CalledProcessError(1, 'curl')
        with self.assertRaises(subprocess.CalledProcessError):
            prune(True, [live, old])
        self.assertEqual(self.removed, [])


if __name__ == '__main__':
    unittest.main()
