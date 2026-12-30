"""Offline tests for the SPB scratch-file retention rules."""
import os
from pathlib import Path
import runpy
import tempfile
import time
from types import SimpleNamespace
from unittest.mock import patch

mod = runpy.run_path(str(Path(__file__).resolve().parents[2] / 'ops/spb/spb-build-clean.py'))
check = mod['inspect']
with tempfile.TemporaryDirectory() as tmp, patch('pwd.getpwnam', return_value=SimpleNamespace(pw_uid=os.getuid())):
    base = Path(tmp)
    build = base / 'fd-automation-image'
    build.mkdir(mode=0o700)
    for name in mod['FD']:
        (build / name).write_text('fixture')
    cutoff = time.time() + 10
    assert check(build, 'fd', time.time() - mod['AGE']) is None
    assert check(build, 'fd', cutoff)
    marker = build / '.keep'
    marker.touch()
    assert check(build, 'fd', cutoff) is None
    marker.unlink()
    target = base / 'target'
    target.write_text('preserve')
    exe = build / 'faucetdesk'
    exe.unlink()
    exe.symlink_to(target)
    assert not check(build, 'fd', cutoff)
    exe.unlink()
    os.link(target, exe)
    assert not check(build, 'fd', cutoff)
    exe.unlink()
    exe.touch()
    with exe.open(), patch.object(Path, 'glob', return_value=[Path('/proc/self')]):
        assert mod['in_use'](build)
    parent = os.open(base, os.O_DIRECTORY)
    try:
        stale = check(build, 'fd', cutoff)
        marker.touch()
        try:
            mod['remove'](parent, build.name, stale)
        except (RuntimeError, KeyError):
            pass
        else:
            raise AssertionError('changed tree accepted')
        marker.unlink()
        records = check(build, 'fd', cutoff)
        assert records
        mod['remove'](parent, build.name, records)
    finally:
        os.close(parent)
    assert not build.exists() and target.read_text() == 'preserve'
    assert not mod['layout']('store', {'miropencart-app', 'storage/public/customer.png'},
                             {'', 'storage', 'storage/public'})
    assert not mod['layout']('upload', {'bundle.tar.zst', 'backup'}, {''})
    assert mod['layout']('upload', {'bundle.tar.zst'}, {''})
    assert mod['layout']('stage', mod['PAYLOAD'], {'', 'payload'})
print('PASS scratch-file retention, open handles, links, changed trees and user data')
