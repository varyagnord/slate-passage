#!/usr/bin/env python3
"""Refresh the pre-authorized Diadoc robot. Only publish tokens for our verified box."""
import fcntl
import http.client
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import time
from urllib.parse import urlencode
from uuid import UUID

PRIVATE = Path('/etc/miropencart/private/diadoc')
TARGET = Path('/etc/miropencart/services/diadoc.token')


def request(host, path, headers, body=None):
    con = http.client.HTTPSConnection(host, timeout=16)
    try:
        con.request('GET' if body is None else 'POST', path, body=body, headers=headers)
        response = con.getresponse()
        if response.status != 200:
            raise SystemExit(f'{host} HTTP {response.status}')
        raw = response.read(2_097_153)
        if len(raw) > 2_097_152:
            raise SystemExit('API response too large')
        return json.loads(raw)
    finally:
        con.close()


def atomic(path, content, shared=False):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as out:
        tmp = Path(out.name)
        try:
            out.write(content.encode())
            out.flush()
            if shared:
                os.fchown(out.fileno(), 0, 10001)
                os.fchmod(out.fileno(), 0o440)
            os.fsync(out.fileno())
            os.replace(tmp, path)
        finally:
            tmp.unlink(missing_ok=True)


def refresh():
    box = UUID((PRIVATE / 'box').read_text().strip())
    expires = PRIVATE / 'expires'
    if TARGET.exists() and expires.exists() and float(expires.read_text()) > time.time() + 1800:
        return
    client = json.loads((PRIVATE / 'client.json').read_text())
    body = urlencode(dict(client_id=client['client_id'], client_secret=client['client_secret'],
                          refresh_token=(PRIVATE / 'refresh').read_text().strip(), grant_type='refresh_token'))
    started = time.time()
    result = request('identity.kontur.ru', '/connect/token',
                     {'Content-Type': 'application/x-www-form-urlencoded'}, body)
    token = result['access_token']
    lifetime = int(result['expires_in'])
    if lifetime < 600 or not re.fullmatch('[!-~]{16,8192}', token):
        raise SystemExit('Unexpected token response')
    info = request('diadoc-api.kontur.ru', '/GetBox?boxId=' + str(box),
                   {'Authorization': 'Bearer ' + token, 'Accept': 'application/json'})
    org = info['Organization']
    if UUID(info['BoxIdGuid']) != box or org['Inn'] != '2900000310' or org['Kpp'] != '290001001':
        raise SystemExit('Unexpected organization')
    atomic(TARGET, token, shared=True)
    atomic(expires, str(started + min(lifetime, 86400)))
    print('Diadoc API verified. Token lifetime in seconds', lifetime)


if __name__ == '__main__':
    os.umask(0o077)
    try:
        with (PRIVATE / 'lock').open('a') as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            refresh()
    except Exception as error:
        sys.exit('Diadoc refresh failed: ' + type(error).__name__)
