import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import art_queue
import resident


class SessionTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root/"jobs").mkdir()
        self.key = '1'*32

    def test_require_exact_lease(self):
        p = self.root/"jobs"/"pending.json"
        with patch.object(resident,"ROOT", self.root), patch('time.time',return_value=1001):
            p.write_text(json.dumps(dict(start=900, key=self.key, edit=True)))
            with self.assertRaises(ValueError):
                resident.kind(self.key)
            (p.parent/(self.key+'.avif')).touch()
            self.assertTrue(resident.kind(self.key))
            for key in ('../', '2'*32):
                with self.assertRaises(ValueError):
                    resident.kind(key)
            p.write_text(json.dumps(dict(start=1, key=self.key, edit=True)))
            with self.assertRaises(ValueError):
                resident.kind(self.key)

    def test_policy_limits(self):
        with patch.object(resident,"HERE",self.root):
            self.assertEqual(resident.policy()["idle"],180)
            for value in (dict(idle=True), dict(busy=-1), dict(window=1201), dict(timeout=1)):
                (self.root/"residency.json").write_text(json.dumps(value))
                with self.assertRaises(ValueError):
                    resident.policy()

    def test_deadline_and_pressure(self):
        with patch.object(resident,'relay') as relay, patch.object(resident,'available',return_value=False):
            self.assertIsNone(resident.next_job(float('inf'),180,4,0))
            self.assertIsNone(resident.next_job(0,180,4,0))
            relay.assert_not_called()

    def test_fair_profile_and_owner(self):
        def submit(i, steps):
            return art_queue.command(self.root,"submit",str(i)*64,str(i)*32,
                                     "Edit this image",json.dumps(dict(steps=steps)).encode())
        a,b = submit(1,40),submit(2,4)
        self.assertEqual(art_queue.claim_edit(self.root,'one',4)[0],b)
        with art_queue.queue(self.root) as db:
            db.execute("UPDATE jobs SET created=created-31 WHERE id=?",(a,))
        submit(3,4)
        self.assertEqual(art_queue.claim_edit(self.root,'two',4)[0],a)
        art_queue.finish(self.root,'one',[a],None,False)
        self.assertEqual(art_queue.command(self.root,'status','1'*64,a),'running')
        with self.assertRaises(ValueError):
            art_queue.command(self.root,'result','2'*64,a)
