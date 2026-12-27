"""Verify Caddy byte-for-byte, including both dictionary codings and fallback."""
import hashlib
import http.client
from pathlib import Path
import sys
from urllib.parse import urlsplit

bundle = Path(sys.argv[1])
origin = urlsplit(sys.argv[2])
connection = (http.client.HTTPSConnection if origin.scheme == 'https' else http.client.HTTPConnection)(
    origin.netloc, timeout=15)


def request(path, ae, available=None, extra=None, method="GET"):
    headers = {"Accept-Encoding": ae}
    if available:
        headers["Available-Dictionary"] = available
    connection.request(method, path, headers=headers | (extra or {}))
    response = connection.getresponse()
    body = response.read()
    return response, body


cases = []
for line in (bundle / 'static.caddy').read_text().splitlines():
    if not line.startswith('/static/v/') or '|:' not in line:
        continue
    entry, filename, mime = line.split()
    path, available = entry.split('|')
    codec = filename.split('.')[-1]
    response, body = request(path, "gzip, br, zstd, " + codec, available)
    assert response.status == 200 and response.getheader("Content-Encoding") == codec, path
    assert response.getheader("Content-Type") == mime, path
    assert response.getheader("Use-As-Dictionary", "").startswith('match="/static/v/'), path
    vary = response.getheader("Vary", "").lower()
    assert "available-dictionary" in vary and "accept-encoding" in vary
    assert hashlib.sha256(body).hexdigest() == filename.split('.')[0]
    assert body == (bundle / filename).read_bytes()
    cases.append((path, available))

assert cases
path, available = cases[0]
for ae, dictionary, expected in [
    ('gzip, deflate, br, zstd, dcb, dcz', available, 'dcb'),
    ('gzip, br, zstd', available, 'br'),
    ('gzip, br, zstd, dcz', None, 'br'),
    ('br, dcb, dcz', available.swapcase(), 'br'),
    ('br, dcb, dcz', cases[1][1], 'br'),
    ('br, dcb;q=0, dcz;q=0', available, 'br'),
    ('zstd, br;q=0', available, 'zstd'),
    ('gzip', available, 'gzip'),
    ('identity', available, None),
]:
    response, body = request(path, ae, dictionary)
    assert response.status == 200 and response.getheader('Content-Encoding') == expected, ae
    assert 'available-dictionary' in response.getheader('Vary', '').lower()
    if not expected:
        assert hashlib.sha256(body).hexdigest()[:24] == path.split('/')[3]
r, data = request(path, 'dcb, dcz, identity', available, {'Range': 'bytes=0-9'})
assert r.status == 206 and len(data) == 10 and not r.getheader('Content-Encoding')
r, data = request(path, 'dcz', available, method='HEAD')
assert r.status == 200 and not data and r.getheader('Content-Encoding') == 'dcz'
r, data = request('/static/v/' + '0'*24 + '/css/app.generated.css', 'br, dcb', available)
assert r.status == 404 and not r.getheader("Use-As-Dictionary")
print(len(cases), 'verified deltas, all negotiation checks passed', origin.netloc)
