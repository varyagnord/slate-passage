"""Offline corruption and fail-closed tests for the SPB image receiver."""
import hashlib
import io
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
from unittest.mock import patch

mod = runpy.run_path(str(Path(__file__).resolve().parents[2] / 'ops/spb/image-zstd.py'))
sha = lambda data: hashlib.sha256(data).hexdigest()
original = b'a' * 8192
layer = sha(original)
config = json.dumps({'rootfs': {'diff_ids': ['sha256:' + layer]}}).encode()
image = sha(config)
base = {'id': '0' * 64, 'layers': []}


def pack(data):
    return subprocess.check_output(['zstd', '-qc'], input=data)


def verify(data, expected=True, truncate=False):
    a, b = pack(config), pack(data)
    msg = {'size': len(original), 'base': base['id'], 'id': image, 'layers': [layer],
           'parts': {image: [len(a), None], layer: [len(b), None]}}
    packet = json.dumps(msg).encode() + b'\n' + a + b
    with tempfile.TemporaryDirectory() as work, patch.object(sys, 'stdin') as stdin:
        stdin.buffer = io.BytesIO(packet[:-1] if truncate else packet)
        receive = mod['receive']
        with patch.dict(receive.__globals__, info=lambda *_: base, preflight=lambda *_: None):
            try:
                receive(Path(work), False)
            except ValueError as err:
                if expected or not str(err).startswith(('truncated transfer', 'hash mismatch')):
                    raise
            else:
                if not expected:
                    raise AssertionError('invalid layer accepted')


verify(original)
verify(b'corrupted', False)
verify(original, False, truncate=True)


def verify_host(fs, available, pressure, expected_error=''):
    with patch.object(subprocess, 'check_output', return_value=fs), patch.object(
        Path, 'read_text', side_effect=[f'MemAvailable: {available} kB', f'full avg10={pressure}']
    ):
        try:
            mod['check_host']()
        except ValueError as err:
            if not expected_error or expected_error not in str(err):
                raise
        else:
            if expected_error:
                raise AssertionError('unsafe host accepted')


verify_host('ext2/ext3', 1048576, '0.00')
verify_host('tmpfs', 2097152, '0.00', 'disk-backed')
verify_host('ext2/ext3', 1048575, '0.00', 'available RAM')
verify_host('ext2/ext3', 2097152, '1.00', 'pressure')
verify_host('ext2/ext3', 2097152, 'unknown', 'pressure')

receiver = mod['remote']('spb', 'receive_on_disk(True)', limited=True)[-1]
for flag in ('--unit=miro-image-receive', 'MemoryMax=640M', 'MemorySwapMax=0', '--pipe'):
    if flag not in receiver:
        raise AssertionError(f'missing receiver safeguard {flag}')
print('PASS image integrity, disk-backed scratch space, RAM, pressure and receiver limits')

size = 512 << 20
assert mod['space_budget'](size, True) == (3584 << 20, 1152 << 20)
assert mod['space_budget'](size, False) == (3072 << 20, 1152 << 20)
