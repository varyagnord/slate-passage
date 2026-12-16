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
