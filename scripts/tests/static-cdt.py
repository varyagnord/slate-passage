"""Verify Caddy byte-for-byte, including both dictionary codings and fallback."""
import base64
import hashlib
import json
import re
import http.client
from pathlib import Path
import sys
from urllib.parse import urlsplit

if not __debug__:
    raise RuntimeError("Run without -O to verify HTTP responses")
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


# A valid old bundle can still pass every delta test after the app has changed.
# Compare against the actual deployed image, not the bundle's own URL list.
if len(sys.argv) > 3:
    root = Path(sys.argv[3])
    manifest = json.loads((root / ".asset-manifest.json").read_text())
    checked = 0
    for key, path in manifest.items():
        if not key.endswith((".css", ".js", ".wasm")):
            continue
        if not re.fullmatch(r"/static/v/[0-9a-f]{24}/[a-zA-Z0-9._/-]+", path):
            raise ValueError(path)
        file = root / path.removeprefix("/static/")
        if not file.resolve().is_relative_to(root.resolve()):
            raise ValueError(path)
        if file.stat().st_size > 4 * 1024 * 1024:
            continue
        sizes = {codec: variant.stat().st_size
                 for codec, suffix in (("br", ".br"), ("zstd", ".zst"), ("gzip", ".gz"), ("identity", ""))
                 if (variant := Path(str(file) + suffix)).is_file()}
        if sizes["identity"] >= 1024:
            assert {"br", "zstd"} <= sizes.keys(), ("Missing precompression", path)
        if not {"br", "zstd"} <= sizes.keys() or min(sizes.values()) >= sizes["identity"]:
            continue
        response, _ = request(path, "gzip, deflate, br, zstd", method="HEAD")
        codec = response.getheader("Content-Encoding", "identity")
        assert response.status == 200 and sizes.get(codec) == min(sizes.values()), (path, codec, sizes)
        assert int(response.getheader("Content-Length", "-1")) == sizes[codec], path
        assert "accept-encoding" in response.getheader("Vary", "").lower(), path
        publish = response.getheader("Use-As-Dictionary", "")
        pattern = "/static/v/*/" + key[8:]
        if key == "/static/js/symbols.min.js":
            pattern = "/static/v/*/js/symbols*.min.js"
        elif key in ("/static/image-editor/avif_enc.wasm", "/static/image-editor/avif-mt.wasm"):
            pattern = "/static/v/*/image-editor/avif*.wasm"
        assert publish == (f'match="{pattern}"' if sizes[codec] >= 1024 else ""), path
        checked += 1
    assert checked, "No eligible assets in image"
    print(checked, "current representations verified", origin.netloc)

cases = {}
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
    signature = {"dcb": b"\xffDCB", "dcz": bytes.fromhex("5e2a4d1820000000")}[codec]
    assert body.startswith(signature + base64.b64decode(available.strip(":"), validate=True))
    cases.setdefault((path, available), set()).add(codec)

pairs = [case for case, codecs in cases.items() if codecs == {"dcb", "dcz"}]
assert pairs, "No verified DCB/DCZ pair"
path, available = pairs[0]
for ae, dictionary, expected in [
    ('gzip, deflate, br, zstd, dcb, dcz', available, 'dcb'),
    ('gzip, br, zstd', available, 'br'),
    ('gzip, br, zstd, dcz', None, 'br'),
    ('br, dcb, dcz', available.swapcase(), 'br'),
    ('br, dcb, dcz', ':' + base64.b64encode(bytes(32)).decode() + ':', 'br'),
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
print(sum(map(len, cases.values())), 'verified deltas, all negotiation checks passed', origin.netloc)
