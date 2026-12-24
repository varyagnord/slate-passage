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
    msg = {'base': base['id'], 'id': image, 'layers': [layer],
           'parts': {image: [len(a), None], layer: [len(b), None]}}
    packet = json.dumps(msg).encode() + b'\n' + a + b
    with tempfile.TemporaryDirectory() as work, patch.object(sys, 'stdin') as stdin:
        stdin.buffer = io.BytesIO(packet[:-1] if truncate else packet)
        receive = mod['receive']
        with patch.dict(receive.__globals__, info=lambda *_: base):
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
