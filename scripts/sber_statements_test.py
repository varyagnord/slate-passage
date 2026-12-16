"""Run locally via python3 -B scripts/sber_statements_test.py. No network."""
import base64
import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from urllib.parse import parse_qs, urlsplit

import sber_statements as bank


class Statements(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        env = patch.multiple(bank, PRIVATE=root, SERVICES=root/'shared', GROUP=os.getgid())
        env.start()
        self.addCleanup(env.stop)
        bank.SERVICES.mkdir()
        bank.save(root/'client.secret', b'fake-secret-only')
        self.pair = dict(access_token='A'*32, refresh_token='R'*32, expires_in=3600,
                         token_type='Bearer', scope='GET_STATEMENT_ACCOUNT openid')
        self.file = bank.SERVICES/'sber-read.token'

    def begin(self):
        with patch('builtins.print') as output:
            bank.run('begin', 'foo', 100)
        link = output.call_args.args[0]
        session = bank.read(bank.PRIVATE/'pending.json')
        args = parse_qs(urlsplit(link).query)
        self.assertEqual(args['scope'], ['openid GET_STATEMENT_ACCOUNT'])
        self.assertEqual(args['code_challenge_method'], ['S256'])
        digest = hashlib.sha256(session['verifier'].encode()).digest()
        self.assertEqual(args['code_challenge'], [base64.urlsafe_b64encode(digest).decode().rstrip('=')])
        self.assertNotIn(session['verifier'], link)
        body = base64.urlsafe_b64encode(json.dumps(dict(nonce=session['nonce'])).encode())
        self.pair['id_token'] = 'header.'+body.decode().rstrip('=')+'.sig'
        return bank.REDIRECT+'?code=x&state='+session['state']

    def authorize(self):
        url = self.begin()
        with patch.object(bank, 'request', return_value=self.pair) as send:
            bank.run('finish', 'foo', 110, url)
            self.assertEqual(send.call_args.args[0]['grant_type'], 'authorization_code')
            with self.assertRaises(FileNotFoundError):
                bank.run('finish', 'foo', 111, url)
            send.assert_called_once()

    def test_bad_callback(self):
        url = self.begin()
        with patch.object(bank, 'request') as send:
            for bad in (url+'z', url+'&state=b', url+'&code=y', url.replace('https:', 'http:'),
                        url.replace('miropencart.ru','example.org'), url+'&error=refused'):
                with self.assertRaises(ValueError):
                    bank.run('finish', 'foo', 111, bad)
            with self.assertRaises(ValueError):
                bank.run('finish', 'foo', 700, url)
            send.assert_not_called()

    def test_nonce_and_scope(self):
        url = self.begin()
        for bad in (dict(scope='openid PAY_DOC_RU GET_STATEMENT_ACCOUNT'), dict(scope='openid'),
                    dict(expires_in=0), dict(access_token='token\n'*10), dict(token_type='Other')):
            with self.assertRaises(ValueError):
                bank.validate(self.pair | bad)
        with patch.object(bank, 'request', return_value=self.pair | dict(id_token='a.e30.b')):
            with self.assertRaises(KeyError):
                bank.run('finish', 'foo', 101, url)
        self.assertFalse(self.file.exists())

    def test_refresh_and_recovery(self):
        self.authorize()
        self.assertEqual(self.file.stat().st_mode & 0o777, 0o440)
        self.assertEqual((bank.PRIVATE/'grant.json').stat().st_mode & 0o777, 0o600)
        pair = self.pair | dict(access_token='B'*24, refresh_token='T'*24)
        with patch.object(bank, 'request', return_value=pair) as send:
            bank.run('refresh', 'foo', 150)
            send.assert_not_called()
            bank.run('refresh', 'foo', 3000)
            self.assertEqual(send.call_args.args[0]['refresh_token'], 'R'*32)
            self.file.unlink()
            bank.run('refresh', 'foo', 3010)
            self.assertEqual(self.file.read_bytes(), b'B'*24)
            send.assert_called_once()
            bank.run('refresh', 'foo', 6000)
            self.assertEqual(send.call_args.args[0]['refresh_token'], 'T'*24)

    def test_failure_retains_last_grant(self):
        self.authorize()
        grant = bank.PRIVATE/'grant.json'
        before = grant.read_bytes()
        with patch.object(bank, 'request', side_effect=TimeoutError), self.assertRaises(TimeoutError):
            bank.run('refresh', 'foo', 3010)
        with patch.object(bank, 'request', return_value=self.pair | dict(scope='openid PAY_DOC_RU')), self.assertRaises(ValueError):
            bank.run('refresh', 'foo', 3010)
        self.assertEqual(self.file.read_bytes(), b'A'*32)
        self.assertEqual(before, grant.read_bytes())

    def test_rotate_only_due_and_no_replay(self):
        now=2000000000
        current=bank.PRIVATE/'client.secret'
        grant=dict(self.pair,client='foo',scope=bank.SCOPE,expires=now+3600,access_token='A'*38)
        bank.save(bank.PRIVATE/'grant.json',json.dumps(grant).encode())
        os.utime(current,(now,now))
        with patch.object(bank,'request',return_value={'clientSecretExpiration':40}) as remote:
            bank.rotate_due('foo',now)
            remote.assert_not_called()
            os.utime(current,(now-26*bank.DAY,)*2)
            bank.rotate_due('foo',now)
            remote.assert_called_once()
            self.assertTrue(remote.call_args.kwargs['rotate'])
            self.assertEqual(current.read_text(),remote.call_args.args[0]['new_client_secret'])
        self.assertFalse((bank.PRIVATE/'rotation.json').exists())
        bank.publish_health(now,True)
        status=json.loads((bank.SERVICES/'sber-health.json').read_text())
        self.assertEqual(set(status),{'checked','certificate_ok','pending','secret_since','token_until'})

    def test_uncertain_rotation_verified_with_grant(self):
        now=2000000000
        current=bank.PRIVATE/'client.secret'
        grant=dict(self.pair,client='foo',scope=bank.SCOPE,expires=now+3600,access_token='A'*38)
        bank.save(bank.PRIVATE/'grant.json',json.dumps(grant).encode())
        os.utime(current,(now-26*bank.DAY,)*2)
        with patch.object(bank,'request',side_effect=TimeoutError) as remote:
            with self.assertRaises(TimeoutError): bank.rotate_due('foo',now)
            with self.assertRaises(ValueError): bank.rotate_due('foo',now)
            remote.assert_called_once()
        candidate=bank.read(bank.PRIVATE/'rotation.json')['candidate']
        self.assertNotEqual(candidate,current.read_text())
        with patch.object(bank,'request',return_value=self.pair) as remote:
            bank.run('refresh','foo',now+3000)
            self.assertEqual(remote.call_args.args[0]['client_secret'],candidate)
        self.assertEqual(current.read_text(),candidate)
        self.assertFalse((bank.PRIVATE/'rotation.json').exists())

    def test_private_secret(self):
        f = bank.PRIVATE/'client.secret'
        f.chmod(0o644)
        with self.assertRaises(ValueError):
            bank.private_file(f)
        alias = bank.PRIVATE/'alias'
        alias.symlink_to(f)
        with self.assertRaises(ValueError):
            bank.private_file(alias)


if __name__ == '__main__':
    unittest.main()
