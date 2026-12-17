import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from urllib.error import HTTPError
import uuid
import relay

class RelayTests(unittest.TestCase):
    def test_delivery_recovers_from_network_loss(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            (root/'jobs').mkdir()
            (root/'bin').mkdir()
            (root/'bin/models.lock.json').write_text('[{"profile":"z","revision":"r1"}]')
            ready=root/'models/z/r1/.ready'
            ready.parent.mkdir(parents=True)
            ready.write_text('r1')
            pending=root/'jobs/pending.json'
            keys=[str(uuid.uuid4()),str(uuid.uuid4()),'A blue shop']
            responses=[ [keys], TimeoutError(), {"ok":True}]
            with patch.object(relay,'home',root),patch.object(relay,'pending',pending),patch.object(relay,'post',side_effect=responses) as send:
                with patch('builtins.print'):
                    relay.tick()
                key=json.loads(pending.read_bytes())['key']
                run=root/'results'/key
                run.mkdir(parents=True)
                (run/'cover-0.avif').write_bytes(b'example')
                relay.tick()
                self.assertEqual(send.call_count,1)
                (run/'.complete').touch()
                with self.assertRaises(TimeoutError):
                    relay.tick()
                self.assertTrue(pending.exists())
                relay.tick()
                self.assertEqual(send.call_args_list[-1],send.call_args_list[-2])
                self.assertFalse(pending.exists())
                self.assertFalse(run.exists())

    def test_no_redirect(self):
        self.assertIsNone(relay.NoRedirect().redirect_request(None,None,None,None,None,None))

    def test_z_selection_before_claim_and_pinned_on_retry(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            (root/'jobs').mkdir()
            (root/'bin').mkdir()
            (root/'bin/models.lock.json').write_text('[{"profile":"z","revision":"r1"}]')
            ready=root/'models/z/r1/.ready'
            ready.parent.mkdir(parents=True)
            pending=root/'jobs/pending.json'
            rows=[[str(uuid.uuid4()),str(uuid.uuid4()),'A blue shop']]
            with patch.object(relay,'home',root),patch.object(relay,'pending',pending),patch.object(
                relay,'post',return_value=rows) as send,patch.dict(relay.os.environ,MIRO_ART_PROFILE='z'),patch('builtins.print'):
                ready.write_text('r2')
                with self.assertRaises(RuntimeError):
                    relay.tick()
                send.assert_not_called()
                ready.write_text('r1')
                relay.tick()
                key=json.loads(pending.read_bytes())['key']
                relay.os.environ['MIRO_ART_PROFILE']='flux'
                relay.tick()
                self.assertEqual(send.call_count,1)
                self.assertEqual(json.loads((root/'jobs'/(key+'.json')).read_bytes()),
                                 dict(profile='z',briefs=['A blue shop']))

    def test_edit_source_and_cleanup(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            (root/'jobs').mkdir()
            (root/'bin').mkdir()
            (root/'bin/models.lock.json').write_text('[{"profile":"z","revision":"r1"}]')
            ready=root/'models/z/r1/.ready'
            ready.parent.mkdir(parents=True)
            ready.write_text('r1')
            pending=root/'jobs/pending.json'
            keys=[str(uuid.uuid4()),str(uuid.uuid4()),'8 Keep all objects but change the light','QUJD']
            with patch.object(relay,'home',root),patch.object(relay,'pending',pending),patch.object(relay,'post',side_effect=[keys,{"ok":True}]) as send,patch("builtins.print"):
                relay.tick()
                key=json.loads(pending.read_bytes())['key']
                self.assertEqual((root/'jobs'/(key+'.avif')).read_bytes(),b'ABC')
                self.assertEqual((root/'jobs'/(key+'.settings')).read_text(),'8')
                run=root/'results'/key
                run.mkdir(parents=True)
                (run/'cover-0.avif').write_bytes(b'edited')
                (run/'.complete').touch()
                relay.tick()
                self.assertEqual(send.call_args.args[1],b'edited')
                self.assertFalse(list((root/'jobs').glob(key+'*')))
