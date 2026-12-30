"""Offline publication, crash recovery, cache and per-file release history tests."""
import hashlib
import json
from pathlib import Path
import runpy
import tempfile
from unittest.mock import patch

mod = runpy.run_path(str(Path(__file__).resolve().parents[2] / 'ops/spb/refresh-cdt.py'))
publish = mod['publish']
cdt = mod['CDT']


def tree(path, content):
    path.mkdir(parents=True)
    name = 'js/data.js'
    key = '/static/' + name
    v = 'v/' + hashlib.sha256(content).hexdigest()[:24] + '/' + name
    f = path / v
    f.parent.mkdir(parents=True)
    f.write_bytes(content)
    for ext in ('.br', '.zst'):
        Path(str(f) + ext).write_bytes(b'x' * 1500)
    (path / mod['MANIFEST']).write_text(json.dumps({key: '/static/' + v}))


with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    site, pending, status = (root / f for f in ('site', 'pending', 'status'))
    old = b'other rules\n import miro-static-old.caddy\n'
    site.write_bytes(old)
    name = 'auto-' + 'a' * 24
    record = dict(transaction=name, bundle=name)
    calls = []

    def fail():
        raise RuntimeError('failed public probe')

    with patch.dict(publish.__globals__, SITE=site, ROOT=root, PENDING=pending, STATUS=status,
                    apply=lambda: calls.append(site.read_bytes()), synced=lambda: None):
        new = mod['route'](old, name)
        for ambiguous in (b'', old + old):
            try:
                mod['route'](ambiguous, name)
            except RuntimeError:
                pass
            else:
                raise AssertionError('unsafe import accepted')
        try:
            publish(root / name, fail, record)
        except RuntimeError as err:
            assert str(err) == 'failed public probe'
        else:
            raise AssertionError('probe failure ignored')
        assert calls == [new, old] and not pending.exists() and not status.exists()
        site.write_bytes(new)
        pending.write_text(json.dumps(dict(record, site=old.decode())))
        mod['recover']()
        assert site.read_bytes() == old
        publish(root / name, lambda: None, record)
        pending.write_text(json.dumps(dict(record, site=old.decode())))
        mod['recover']()
        assert site.read_bytes() == new and mod['read'](status) == record
        pending.write_text(json.dumps(dict(record, transaction='other', site=old.decode())))
        site.write_bytes(b'changed elsewhere')
        try:
            mod['recover']()
        except RuntimeError:
            pass
        else:
            raise AssertionError('external edit overwritten')
        assert site.read_bytes() == b'changed elsewhere'

    prior = None
    for i, body in enumerate([b'A', b'B', b'B', b'A']):
        current, snapshot = root / str(i), root / ('history' + str(i))
        snapshot.mkdir()
        tree(current, b'public' * 2000 + body)
        mod['history'](current, prior, snapshot)
        older = cdt['manifest'](snapshot / 'older')
        if i:
            base = next(iter(older.values()))
            assert base[1].read_bytes()[-1:] == (b'A' if i < 3 else b'B')
            target = next(iter(cdt['manifest'](current).values()))
            for codec in ('dcb', 'dcz'):
                data = cdt['encode'](base, target, codec)
                f = root / (hashlib.sha256(data).hexdigest() + '.' + codec)
                f.write_bytes(data)
                assert cdt['encode'](base, target, codec, f) == data
                f.write_bytes(b'bad')
                assert cdt['encode'](base, target, codec, f) == data
        prior = snapshot
print('OK rollback, recovery, concurrent edits, per-file history, both codecs and cache corruption')

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    a, b = root / 'a', root / 'b'
    for d in (a, b):
        d.mkdir()
        (d / 'static.caddy').write_text('root * ' + str(d))
        (d / 'data.dcz').write_bytes(b'data')
    assert mod['identical'](a, b)
    (b / 'data.dcz').write_bytes(b'different')
    assert not mod['identical'](a, b)
    with patch.dict(mod['collect'].__globals__, ROOT=root, STATE=root):
        names = ['auto-' + char * 24 for char in 'abc']
        for name in names:
            (root / name).mkdir()
            (root / (name + '.tar.zst')).touch()
        mod['collect'](set(names[:2]))
        assert (root / names[0]).exists() and (root / names[1]).exists()
        assert not (root / names[2]).exists()
        assert not (root / (names[2] + '.tar.zst')).exists()
        assert a.exists() and b.exists()
print('OK equivalent bundles, payload drift, bounded retention')

# Exercise the complete generator on upgrade, unrelated deploy and rollback.
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    prior = reuse = None
    for i, body in enumerate([b'A', b'B', b'B', b'A']):
        current, snapshot, bundle = (root / f'{kind}-{i}' for kind in ('current', 'snapshot', 'bundle'))
        snapshot.mkdir()
        tree(current, b'public' * 2000 + body)
        mod['history'](current, prior, snapshot)
        cdt['build'](current, snapshot / 'older', bundle, '/var/lib/miro-cdt/auto-test',
                     reuse=reuse, workers=1)
        if i:
            assert len(list(bundle.glob('*.dcb'))) == len(list(bundle.glob('*.dcz'))) == 1
            base_hash = next(iter(cdt['manifest'](snapshot / 'older').values()))[2]
            target = next(iter(cdt['manifest'](current).values()))
            for codec, offset in [('dcb', 4), ('dcz', 8)]:
                data = next(bundle.glob('*.' + codec)).read_bytes()
                assert data[offset:offset + 32] == base_hash
                assert (target[0], base_hash, codec) in cdt['verified_cache'](bundle)
            if i == 2:
                assert mod['identical'](bundle, reuse)
        prior, reuse = snapshot, bundle
print('OK update, identical release, rollback and wire dictionary hashes')
