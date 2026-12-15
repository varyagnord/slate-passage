#!/usr/bin/env python3
"""SPB only. Read one provider-issued bearer token on stdin. Never activate payments."""
import argparse
import os
from pathlib import Path
import re
import sys
import tempfile

ROOT = Path('/etc/miropencart/services')
TOKENS = ('sber-read', 'tbank-read', 'tbank-draft', 'tochka-read', 'tochka-draft', 'diadoc')


def install(folder, name, data, group):
    if name not in TOKENS or not re.fullmatch(rb'[!-~]{16,8192}', data):
        raise SystemExit('Invalid token format')
    if folder.is_symlink() or folder.stat().st_uid != 0 or folder.stat().st_mode & 0o027:
        raise SystemExit('Unsafe token directory')
    for candidate in TOKENS:
        other = folder / (candidate + '.token')
        if candidate != name and other.exists() and other.read_bytes().strip() == data:
            raise SystemExit('Use separate tokens for each service and scope')
    with tempfile.NamedTemporaryFile(dir=folder, delete=False) as tmp:
        path = Path(tmp.name)
        try:
            tmp.write(data)
            tmp.flush()
            os.fchown(tmp.fileno(), 0, group)
            os.fchmod(tmp.fileno(), 0o440)
            os.fsync(tmp.fileno())
            os.replace(path, folder / (name + '.token'))
        finally:
            path.unlink(missing_ok=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('name', choices=TOKENS)
    args = parser.parse_args()
    if os.geteuid() or sys.stdin.isatty():
        parser.error('Run as root, redirect a protected file to stdin')
    raw = sys.stdin.buffer.read(8195)
    if len(raw) >= 8195:
        parser.error('Input too long')
    install(ROOT, args.name, raw.rstrip(b'\r\n'), 10001)
    print('Installed. Service settings and signing permissions unchanged.')
