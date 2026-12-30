#!/usr/bin/env python3
"""Offline integration gate. Run in the audited checkout, not in an incoming archive."""
from pathlib import Path
import hashlib
import runpy
import subprocess
import sys
import unittest
from types import SimpleNamespace
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
retain = runpy.run_path(str(ROOT / 'ops/spb/retain-images.py'))
transfer = runpy.run_path(str(ROOT / 'ops/spb/image-zstd.py'))


def fixture(number):
    image = f'{number:016x}' + '0' * 48
    return dict(Id=image, Names=['localhost/miropencart:stage-' + image[:16]],
                Created=number, Containers=0)


class Release(unittest.TestCase):
    def test_retention(self):
        rows = [fixture(n) for n in range(14)]
        rows[11]['Names'].append(retain['LIVE'])
        rows[11]['Containers'] = 2
        rows[0]['Names'].append('localhost/miropencart:pin-audit')
        rows[1]['Containers'] = 1
        rows[2]['Names'] = ['docker.io/pgvector/pgvector:stable']
        rows[3]['Names'].append('localhost/miropencart:before-merge42')
        rows[4]['Names'].append('localhost/miropencart:pin-before-0123456789ab')
        active = rows[11]['Id']
        self.assertEqual(list(retain['candidates'](rows, active, set())), [])
        old = list(retain['candidates'](rows + rows, active, {r["Id"] for r in rows if r != rows[8]}))
        self.assertEqual([k for k, _ in old], [rows[n]['Id'] for n in [3, 4, 5, 6, 7, 9, 10]])
        self.assertEqual(len(old[0][1]), 2)
        with self.assertRaises(RuntimeError):
            list(retain['candidates'](rows, 'unknown', set()))

    def test_disk(self):
        # Reuse disk between assembly and import. At load time the archive
        # is already on disk, so only two image sizes remain to be allocated.
        for mb in (64, 128, 400, 512):
            size = mb << 20
            reserve = 2 << 30
            scratch = 2 * size + (128 << 20)
            store = reserve + 2 * size
            shared = reserve + max(scratch, 3 * size)
            self.assertEqual(transfer['space_budget'](size, True), (shared, scratch))
            self.assertEqual(transfer['space_budget'](size, False), (store, scratch))
            for same, loading, store_need, tmp_need in (
                (True, False, shared, 0), (False, False, store, scratch),
                (True, True, store, 0), (False, True, store, 0)
            ):
                with self.subTest(mb=mb, same=same, loading=loading), \
                        patch('pathlib.Path.stat', autospec=True) as st, \
                        patch('shutil.disk_usage') as usage:
                    tmp = Path('/var/tmp')
                    root = Path('/var/lib/containers/storage')
                    st.side_effect = lambda p: SimpleNamespace(st_dev=1 if same or p == root else 2)
                    free = {root: store_need, tmp: tmp_need}
                    usage.side_effect = lambda p: SimpleNamespace(free=free[p])
                    transfer['preflight'](size, loading=loading)
                    for path, required in free.items():
                        if required:
                            free[path] -= 1
                            with self.assertRaises(ValueError):
                                transfer['preflight'](size, loading=loading)
                            free[path] += 1

    def test_migrations(self):
        versions = [int(f.name.split('_')[0]) for f in (ROOT / 'migrations').glob('*.sql')]
        self.assertEqual(len(set(versions)), len(versions))
        self.assertTrue(set(range(20261226000199, 20261226000212)) <= set(versions))
        self.assertIn(20261224999990, versions)
        # Immutable SQLx history verified against SPB on 30 December.
        known = sorted(p for p in (ROOT / 'migrations').glob('*.sql')
                       if int(p.name.split('_')[0]) <= 20261230000246)
        self.assertEqual(len(known), 235)
        full = hashlib.sha256()
        for path in known:
            full.update(path.name.encode() + b'\0' + hashlib.sha384(path.read_bytes()).digest())
        self.assertEqual(full.hexdigest(), "342cfca77aeb27bffc615f3f195dfb46dbf66ccb6d9846a1d24c090b13e0c78d")
        # Deployed SQLx set at 3f50745. Also works in a source distribution without .git.
        digest = hashlib.sha256()
        for path in sorted((ROOT / 'migrations').glob('*.sql')):
            if int(path.name.split('_')[0]) <= 20261226000210:
                digest.update(path.name.encode() + b'\0' + hashlib.sha384(path.read_bytes()).digest())
        self.assertEqual(digest.hexdigest(), "d9030d8a35b8912159951ef0978fc131de5754e1611ece961749059a10961587")


if __name__ == '__main__':
    if not unittest.main(argv=[sys.argv[0]], exit=False).result.wasSuccessful():
        sys.exit(1)
    subprocess.run([sys.executable, '-B', 'scripts/tests/main-release.py'], cwd=ROOT, check=True)
    subprocess.run([sys.executable, '-B', 'scripts/tests/retain-images.py'], cwd=ROOT, check=True)
    subprocess.run([sys.executable, '-I', 'scripts/tests/spb-backup-retention.py'], cwd=ROOT, check=True)
    for version in range(33, 43):
        subprocess.run([sys.executable, f'scripts/tests/release-gate-v{version}.py'],
                       cwd=ROOT, check=True)
    subprocess.run(['node', '--check', 'crates/templates/static/js/admin-workspace.js'],
                   cwd=ROOT, check=True)
    subprocess.run(['scripts/miro-cargo', 'test', '--locked', '--offline'], cwd=ROOT, check=True)
