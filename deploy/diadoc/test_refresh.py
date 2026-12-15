import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from uuid import uuid4

import refresh


class RobotTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        base = Path(folder.name)
        self.token = base / 'access'
        self.box = str(uuid4())
        (base / 'box').write_text(self.box)
        (base / 'refresh').write_text('fixture')
        (base / 'client.json').write_text('{"client_id":"test","client_secret":"fixture"}')
        self.reply = {'access_token': 'a' * 40, 'expires_in': 86400}
        self.org = {'BoxIdGuid': self.box, 'Organization': {'Inn': '2900000310', 'Kpp': '290001001'}}
        for mocked in (patch.object(refresh, 'PRIVATE', base), patch.object(refresh, 'TARGET', self.token),
                       patch.object(os, 'fchown')):
            mocked.start()
            self.addCleanup(mocked.stop)

    def test_expiry_and_cache(self):
        with patch.object(refresh, 'request', side_effect=[self.reply, self.org]) as http:
            refresh.refresh()
            refresh.refresh()
            self.assertEqual(http.call_count, 2)
            self.assertEqual(self.token.stat().st_mode & 0o777, 0o440)
            self.assertEqual(self.token.read_text(), self.reply['access_token'])

    def test_invalid_box_preserves_token(self):
        self.token.write_text('old')
        self.org['BoxIdGuid'] = str(uuid4())
        with patch.object(refresh, 'request', side_effect=[self.reply, self.org]):
            with self.assertRaises(SystemExit):
                refresh.refresh()
        self.assertEqual(self.token.read_text(), 'old')

    def test_invalid_token_does_not_reach_diadoc(self):
        for text in ['x', 'bad\n' * 12, 'a' * 8193]:
            self.reply['access_token'] = text
            with patch.object(refresh, 'request', return_value=self.reply) as http:
                with self.assertRaises(SystemExit):
                    refresh.refresh()
                self.assertEqual(http.call_count, 1)
                self.assertFalse(self.token.exists())


if __name__ == '__main__':
    unittest.main()
