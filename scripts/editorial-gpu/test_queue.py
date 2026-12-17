import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import uuid

import art_queue as q
import relay
import cover


class QueueTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "jobs").mkdir()
        self.owner = "1" * 64
        self.other = "2" * 64
        self.key = "a" * 32

    def request(self, action="submit", owner=None, key=None, scene="A red bicycle"):
        return q.command(self.root, action, owner or self.owner, key or self.key, scene)

    def test_isolation(self):
        job = self.request()
        self.assertEqual(self.request(), job)
        with self.assertRaises(ValueError):
            self.request(scene="A blue bicycle")
        for action in ("status", "cancel", "result"):
            with self.assertRaises(ValueError):
                self.request(action, self.other, job)
        self.assertEqual(self.request("cancel",key=job), "cancelled")
        self.assertEqual(q.claim(self.root,"test"), [])

    def test_fair(self):
        for i in range(8):
            self.request(key=f"{i:032x}")
        with self.assertRaises(ValueError):
            self.request()
        other = self.request(owner=self.other)
        batch = q.claim(self.root,"test")
        self.assertEqual(len(batch),6)
        self.assertEqual(batch[1][0], other)
        self.assertEqual(len(q.claim(self.root,"next")),3)
        q.finish(self.root,"test",[other],None,False)
        self.assertEqual(self.request("status",self.other,other),"failed")

    def test_mixed(self):
        job = self.request()
        root = self.root
        pending = root / "jobs/pending.json"
        (root / "bin").mkdir()
        (root / "bin/models.lock.json").write_text('[{"profile":"z","revision":"r"}]')
        ready = root / "models/z/r/.ready"
        ready.parent.mkdir(parents=True)
        ready.write_text("r")
        rows = [[str(uuid.uuid4()),str(uuid.uuid4()),"Magazine cover"]]
        with patch.object(relay,"home",root),patch.object(relay,"pending",pending),patch.object(
                relay,"post",return_value=rows) as send,patch("builtins.print"):
            relay.tick()
            key = json.loads(pending.read_bytes())["key"]
            self.assertEqual(cover.job(root,key)[2:],(1, ["A red bicycle","Magazine cover"]))
            run = root / "results" / key
            run.mkdir(parents=True)
            (run/"cover-0.avif").write_bytes(b"client")
            (run/"cover-1.avif").write_bytes(b"market")
            (run/".complete").touch()
            relay.tick()
            self.assertEqual(send.call_args.args[1],b"market")
            self.assertEqual(self.request("result",key=job),b"client")
            with patch.object(q.time, "time", return_value=q.time.time()+3610):
                self.assertEqual(self.request("status",key=job),"expired")

    def test_interrupted_claim(self):
        job = self.request()
        q.claim(self.root,"test")
        with patch.object(q.time, "time", return_value=q.time.time()+1202):
            self.assertEqual(self.request("status",key=job),"expired")
            self.assertEqual(self.request(),job)
            self.assertFalse(q.claim(self.root,"other"))

    def test_simultaneous_retries(self):
        from concurrent.futures import ThreadPoolExecutor
        with ThreadPoolExecutor(8) as workers:
            ids = list(workers.map(lambda _: self.request(),range(20)))
        self.assertEqual(len(set(ids)),1)
        self.assertEqual(len(q.claim(self.root,"unique")),1)

    def test_edit_isolated_from_generation_and_other_owners(self):
        image = b"private input"
        job = q.command(self.root, "submit", self.owner, self.key, "A green mug", image)
        self.assertEqual(q.claim(self.root,"ordinary"), [])
        with self.assertRaises(ValueError):
            q.command(self.root,"submit", self.owner, self.key, "A green mug", b"changed")
        with self.assertRaises(ValueError):
            self.request("status", owner=self.other, key=job)
        self.assertEqual(q.claim_edit(self.root,"edit"), (job,"A green mug",image))
        self.assertIsNone(q.claim_edit(self.root,"double"))
        q.finish(self.root,"edit",[job],self.root,False)
        self.assertEqual(self.request("status",key=job),"failed")
