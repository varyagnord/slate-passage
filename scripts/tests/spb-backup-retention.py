"""Offline regression tests, no access to real backups or SSH."""
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess as sp
import tempfile
import time
import unittest
from unittest.mock import patch, Mock

OPS = Path(__file__).resolve().parents[2] / 'ops/spb'
source = runpy.run_path(str(OPS / 'backup-source.py'))
pull = runpy.run_path(str(OPS / 'backup-pull.py'))
transfer = runpy.run_path(str(OPS / 'image-zstd.py'))
DAILY = source['DAILY']
KEEP = time.time() + 10 * 86400


def fixture(d, files):
    d.mkdir(mode=0o700)
    hashes = []
    for name in sorted(files - {'SHA256SUMS'}):
        data = (str(d.name) + name).encode()
        (d / name).write_bytes(data)
        hashes.append(hashlib.sha256(data).hexdigest() + '  ' + name)
    (d / 'SHA256SUMS').write_text('\n'.join(hashes) + '\n')
    for f in d.iterdir():
        f.chmod(0o600)


class Snapshot(unittest.TestCase):
    def test_independent_restic_export_and_recheck(self):
        import io
        import tarfile
        d = self.root / DAILY / '20261001-020000'
        (d / 'files.tar.gz').unlink()
        payload = b'1234' * 256
        original = self.extra / 'restored'
        original.write_bytes(payload)
        manifest = d / 'files.restic'
        manifest.write_text(f"{'a'*64} 1024 {hashlib.sha256(payload).hexdigest()}\n")
        manifest.chmod(0o600)
        (d / 'SHA256SUMS').write_bytes(sp.check_output(
            ['sha256sum', 'postgres.dump', 'files.restic', 'config.tar.gz'], cwd=d))
        self.paths, self.before, self.plan = self.choose()
        item = str(d.relative_to(self.root) / 'files.tar')
        self.assertIn(item, self.plan['files'])
        with patch.dict(source['pack'].__globals__, restic=lambda *args: ['cat', original]):
            dst = io.BytesIO()
            source['pack'](self.root, self.paths, dst)
            with tarfile.open(fileobj=io.BytesIO(dst.getvalue())) as archive:
                self.assertEqual(archive.extractfile(item).read(), payload)
                self.assertCountEqual(self.plan['files'], archive.getnames())
            digest = hashlib.sha256(dst.getvalue()).hexdigest()
            original.write_bytes(b'changed!' * 128)
            with self.assertRaisesRegex(RuntimeError,'snapshot checksum'):
                self.move(digest)
            self.assertTrue(d.is_dir())
            original.write_bytes(payload)
            # Moving back changes ctime, so the operator must obtain a fresh plan.
            self.paths, self.before, self.plan = self.choose()
            self.move(digest)
            self.assertFalse(d.exists())

    def test_unknown_or_shared_snapshot_blocks_rotation(self):
        groups = source['select'](self.root, KEEP)
        d = groups[0][0]
        manifest = d / 'files.restic'
        manifest.write_text("latest 1024 " + 'f'*64 + '\n')
        with self.assertRaisesRegex(RuntimeError, 'invalid snapshot'):
            source['snapshot'](d)
        manifest.write_text('a'*64 + ' 1024 ' + 'b'*64 + '\n')
        with patch.dict(source['ensure_distinct'].__globals__, restic=lambda *args: ['true']), \
             patch.object(sp, 'check_output', return_value=b'[]'):
            with self.assertRaisesRegex(RuntimeError, 'missing or mismatched'):
                source['ensure_distinct'](groups)
        shutil.copyfile(manifest, groups[1][0] / 'files.restic')
        with self.assertRaisesRegex(RuntimeError, 'shared snapshot'):
            source['ensure_distinct'](groups)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = root = Path(tmp.name)
        (root / DAILY.parent).mkdir(mode=0o700)
        (root / DAILY).mkdir(mode=0o700)
        for i in range(1, 8):
            fixture(root / DAILY / f'2026100{i}-020000', source['DAILY_FILES'])
        for i in range(5):
            p = root / f'miro-main.test000{i}'
            fixture(p, source['RELEASE_FILES'])
            os.utime(p, (100, 100))
        self.extra = root / 'not-this-project'
        self.extra.mkdir()
        self.old = root / 'miro-main.test0000'
        self.paths, self.before, self.plan = self.choose()
        self.quiet = patch.dict(source['retire'].__globals__, quiet=lambda _: None)
        self.quiet.start()
        self.addCleanup(self.quiet.stop)

    def choose(self, now=KEEP):
        return source['report'](self.root, source['select'](self.root, now))

    def digest(self):
        cmd = source['tar'](self.root, [p.relative_to(self.root) for p in self.paths])
        return hashlib.sha256(sp.check_output(cmd)).hexdigest()

    def move(self, digest):
        source['retire'](self.root, self.paths, self.before, digest)

    def test_repeated_today_does_not_displace_a_protected_day(self):
        fixture(self.root / DAILY / '20261007-130500', source['DAILY_FILES'])
        paths, _, plan = self.choose()
        self.assertEqual(plan['kept']['daily'], 6)
        self.assertNotIn(self.root / DAILY / '20261003-020000', paths)

    def test_floor_ties_and_replay(self):
        self.assertEqual(self.plan['kept'], {'daily': 5, 'release': 3})
        self.assertEqual(len(self.paths), 4)
        self.assertIn(self.old, self.paths)
        self.move(self.digest())
        self.assertEqual(self.choose()[0], [])
        self.assertTrue(self.extra.is_dir())
        with self.assertRaises(FileNotFoundError):
            self.move('0' * 64)

    @unittest.skipUnless(shutil.which('/usr/bin/borg'), 'Borg 1.x is optional for general CI')
    def test_encrypted_restore_and_idempotent_retry(self):
        if not sp.check_output(['/usr/bin/borg', '--version']).startswith(b'borg 1.'):
            self.skipTest('requires Borg 1.x')
        archive = self.extra / 'store'
        conf = self.extra / 'config'
        cli = pull['pull']
        tar = source['tar'](self.root, [p.relative_to(self.root) for p in self.paths])
        commits = []

        def local(op, *args):
            if op == 'plan':
                return ['/usr/bin/printf', '%s', json.dumps(self.plan)]
            if op == 'pack':
                return tar
            self.assertEqual(op, 'retire')
            self.assertEqual(args, (self.plan['key'], self.digest()))
            commits.append(op)
            if len(commits) == 1:
                return ['/usr/bin/false']  # Simulate a disconnect after verification.
            self.move(args[1])
            return ['/usr/bin/printf', '%s', json.dumps(dict(retired=len(self.paths), free=1))]

        with patch.dict(os.environ, HOME=str(self.extra)), \
                patch.dict(cli.__globals__, REPO=archive, CONF=conf, remote=local, SSH=['/bin/sh', '-c']), \
                patch('shutil.disk_usage', return_value=type('Disk', (), {'free': 12 << 30})):
            pull['initialize']()
            with self.subTest('producer exits after writing a complete tar'):
                def broken(op, *args):
                    if op == 'pack':
                        return ['sh', '-c', '"$@"; exit 1', 'producer', *tar]
                    return local(op, *args)

                with patch.dict(cli.__globals__, remote=broken), self.assertRaises(sp.CalledProcessError):
                    cli(True)
                self.assertEqual(pull['call']('list', '--short', archive), b'')
                self.assertTrue(self.old.exists())
                self.assertFalse(commits)
            with self.assertRaises(sp.CalledProcessError):
                cli(True)
            self.assertTrue(self.old.exists())
            cli(True)
            self.assertFalse(self.old.exists())
            self.assertEqual(len(pull['call']('list', '--short', archive).splitlines()), 1)
            pull['list_sets'](True)
            with self.assertRaisesRegex(RuntimeError, 'incomplete restore'):
                pull['restore_check'](f"{archive}::miro-{self.plan['key']}", ['missing'])
            (conf / 'repository').write_text('0' * 64)
            with self.assertRaisesRegex(RuntimeError, 'wrong archive'):
                pull['verified_repository']()

    def test_bad_digest_rolls_back_even_after_move(self):
        with self.assertRaisesRegex(RuntimeError, 'restored bytes'):
            self.move('1' * 64)
        self.assertEqual(self.choose()[0], self.paths)
        self.assertFalse(any(self.root.glob('.miro-retiring-*')))

    def test_recent_and_short_history(self):
        self.assertEqual(self.choose(time.time())[0], [])
        recent = self.root / 'miro-main.test0004'
        for f in recent.iterdir():
            f.unlink()
        recent.rmdir()
        self.assertEqual(self.choose()[2]['kept']['release'], 3)
        self.assertNotEqual(self.plan['key'], self.choose()[2]['key'])

    def test_time_alone_can_change_the_selection_on_retry(self):
        # The first transfer finished more than one hour after the last
        # release. Overnight, daily snapshots also reach the four-day floor.
        _, _, early = self.choose(time.time() + 7200)
        self.assertEqual((early['daily'], early['count']), (0, 2))
        self.assertEqual(self.plan['daily'], 2)
        self.assertNotEqual(early['key'], self.plan['key'])
        # Same inputs in a different second must still reuse the first transfer.
        self.assertEqual(early['key'], self.choose(time.time() + 7250)[2]['key'])

    def test_protected_metadata_changes_token(self):
        (self.root / 'miro-main.test0004/db.dump').write_bytes(b'changed')
        self.assertNotEqual(self.plan['key'], self.choose()[2]['key'])

    def test_symlink_hardlink_mode_extra(self):
        src = self.old / 'db.dump'
        src.chmod(0o666)
        with self.assertRaises(RuntimeError):
            self.choose()
        src.chmod(0o600)
        os.link(src, self.extra / 'copy')
        with self.assertRaises(RuntimeError):
            self.choose()
        src.unlink()
        src.symlink_to(self.extra / 'copy')
        with self.assertRaises(RuntimeError):
            self.choose()
        src.unlink()
        (self.old / 'other').touch()
        with self.assertRaises(RuntimeError):
            self.choose()

    def test_unexpected_content_and_open_file(self):
        good = self.digest()
        with patch.dict(source['retire'].__globals__, quiet=lambda _: source['quiet']([self.old])), \
                (self.old / 'db.dump').open('rb'), \
                patch.object(Path, 'glob', return_value=iter([Path('/proc/self')])):
            with self.assertRaisesRegex(RuntimeError, 'open backup'):
                self.move(good)
        (self.old / 'db.dump').write_text('mutated')
        with self.assertRaises(RuntimeError):
            self.move(good)
        with self.assertRaisesRegex(RuntimeError, 'checksum mismatch'):
            source['validated'](self.old)

    def test_bad_checksum_paths(self):
        for content in ['0' * 64 + '  ../db.dump', '', 'invalid']:
            (self.old / 'SHA256SUMS').write_text(content)
            with self.assertRaises(RuntimeError):
                source['validated'](self.old)

    def test_restore_failure_never_commits(self):
        cli = pull['pull']
        calls = []
        def remote(op, *args):
            calls.append(op)
            return ['never']
        with patch.dict(cli.__globals__, remote=remote, repo_id=lambda: 'id',
                        private=lambda *_: None, call=lambda *_: b''), \
                patch.object(Path, 'read_text', return_value='id'), \
                patch.object(sp, 'check_output', return_value=json.dumps(self.plan)), \
                patch('shutil.disk_usage', return_value=type('Disk', (), {'free': 12 << 30})), \
                patch.dict(cli.__globals__, restore_check=Mock(side_effect=IOError)):
            with self.assertRaises(IOError):
                cli(True)
        self.assertEqual(calls, ['plan', 'pack'])

    def test_quarantine_and_lock(self):
        with source['locked'](self.root / DAILY):
            with self.assertRaises(BlockingIOError), source['locked'](self.root / DAILY):
                self.fail('double lock')
        (self.root / '.miro-retiring-interrupted').mkdir()
        with self.assertRaisesRegex(RuntimeError, 'interrupted move'):
            self.choose()

    def test_rotation_during_transfer(self):
        with patch.dict(source['run'].__globals__, ROOT=self.root), patch('os.geteuid', return_value=0), \
                patch.object(sp, 'check_output', return_value='activating\n'):
            with self.assertRaisesRegex(RuntimeError, 'backup in progress'):
                source['run']('pack', self.plan['key'])

    def test_old_fallback_protects_five(self):
        script = (OPS / 'host/backup.sh').read_text().split('# Keep the existing 14-day', 1)[1]
        script = 'set -eu -o pipefail\ndirectory=$1\n' + script[script.index('export LC_ALL=C'):]
        cmd = ['bash', '-c', script, 'test', str(self.root / DAILY)]
        for d in (self.root / DAILY).iterdir():
            hashes = sp.check_output(['sha256sum', 'postgres.dump', 'files.tar.gz', 'config.tar.gz'],
                                     cwd=d)
            (d / 'SHA256SUMS').write_bytes(hashes)
            os.utime(d, (100, 100))
        (self.root / DAILY / '20261001-020000/extra').touch()
        os.utime(self.root / DAILY / '20261001-020000', (100, 100))
        bad = self.root / DAILY / '20261007-020000/postgres.dump'
        original = bad.read_bytes()
        bad.write_bytes(b'changed')
        self.assertNotEqual(sp.run(cmd).returncode, 0)
        self.assertEqual(len(list((self.root / DAILY).iterdir())), 7)
        bad.write_bytes(original)
        sp.run(cmd, check=True)
        self.assertEqual(len(list((self.root / DAILY).iterdir())), 6)
        self.assertFalse((self.root / DAILY / '20261002-020000').exists())
        self.assertTrue((self.root / DAILY / '20261001-020000/extra').is_file())

    def test_dry_run_and_low_space(self):
        cli = pull['pull']
        with patch.dict(cli.__globals__, remote=Mock(return_value=['never']), repo_id=lambda: 'id',
                        private=lambda *_: None, call=Mock()), \
                patch.object(Path, 'read_text', return_value='id'), \
                patch.object(sp, 'check_output', return_value=json.dumps(self.plan)), \
                patch('shutil.disk_usage', return_value=type('Disk', (), {'free': 1})):
            cli(False)
            with self.assertRaisesRegex(RuntimeError, 'disk low'):
                cli(True)
            cli.__globals__['call'].assert_not_called()
            self.assertEqual(cli.__globals__['remote'].call_count, 2)

    def test_opt_in_and_failed_unit(self):
        hook = transfer['maintain_backups']
        with patch.object(Path, 'home', return_value=self.root), patch.object(sp, 'run') as command:
            hook()
            command.assert_not_called()
            marker = self.root / '.config/miro-spb-archive/before-load'
            marker.parent.mkdir(parents=True)
            marker.write_text('enabled\n')
            marker.chmod(0o644)
            with self.assertRaises(ValueError):
                hook()
            marker.chmod(0o600)
            command.side_effect = sp.CalledProcessError(1, 'systemctl')
            with self.assertRaises(sp.CalledProcessError):
                hook()
            command.assert_called_once_with(
                ['systemctl', '--user', 'start', 'miro-spb-backups.service'], check=True)


if __name__ == '__main__':
    unittest.main()
