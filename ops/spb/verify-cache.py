#!/usr/bin/env python3
"""Public delivery checks against the manifest of the running image."""
from hashlib import sha256
from http.client import HTTPSConnection
import json
from pathlib import Path
import re
import sys
from urllib.parse import urlsplit

root, origin = sys.argv[1:]
manifest = json.loads((Path(root) / '.asset-manifest.json').read_bytes())
host = urlsplit(origin).hostname
conn = HTTPSConnection(host, timeout=10)


def get(path, status=200, **headers):
    assert path.startswith('/') and not path.startswith('//'), path
    conn.request('GET', path, headers=headers)
    r = conn.getresponse()
    body = r.read()
    assert r.status == status, (path, r.status, status)
    return r.headers, body


def validate(path, policy):
    h, body = get(path)
    assert policy in h.get('cache-control', ''), (path, h.get('cache-control'))
    assert h.get('etag'), path
    _, empty = get(path, 304, **{'If-None-Match': h['etag']})
    assert not empty, path
    return h, body


pages = ['/'] if host.startswith('docs.') else ['/catalog', '/blog', '/news', '/forum', '/authors']
images = set()
versions = set()
for page in pages:
    _, body = validate(page, 'must-revalidate')
    text = body.decode()
    plain = re.search(r'(?:src|href|srcset)="(/static/(?!v/)[^"?# ]+)', text)
    assert not plain, (page, plain[1])
    if page == '/catalog':
        product = re.search(r'data-cover-link href="(/module/[\w-]+)"', text)
        assert product
        pages.append(product[1])
    assert not re.search(r'(?:src|poster|srcset)="[^"]*?\.(?:png|jpe?g|gif|webp)\b', text, re.I), page
    for url in re.findall(r'/static/v/[a-f0-9]{24}/[\w./-]+', text):
        assert url in manifest.values(), (page, url)
        versions.add(url)
    images.update(re.findall(r'/media/images/[a-f0-9-]+-card-\d+\.avif(?:\?v=[a-f0-9]{24})?', text))

assert versions, host
for suffix in ('.js', '.css', '.avif'):
    sample = next((p for p in sorted(versions) if p.endswith(suffix)), None)
    if not sample:
        continue
    h, body = validate(sample, 'immutable')
    assert sha256(body).hexdigest()[:24] == sample.split('/')[3], sample
    if suffix == '.avif':
        assert h['content-type'] == 'image/avif' and body[4:8] == b'ftyp', sample
if not host.startswith('docs.'):
    for path in ['/cart', '/auth/login', product[1] + '/live.json', '/sw.js']:
        h, body = get(path)
        assert 'no-store' in h.get('cache-control', ''), path
        if path.endswith('live.json'):
            assert json.loads(body)['slug'] == product[1].split('/')[-1]
    assert b'MAX_MEDIA_ENTRIES' in body and b'MAX_STATIC_ENTRIES' in body
    validate('/static/js/live-hub.js', 'no-cache')
    for url in sorted(images)[:5]:
        h, body = validate(url, 'immutable')
        assert h['content-type'] == 'image/avif' and body[4:8] == b'ftyp'
        assert url.endswith('?v=' + sha256(body).hexdigest()[:24]), url
print(host, 'validated ETags, 304 and policies:', len(pages), 'pages,', len(versions), 'manifest URLs,', min(5,len(images)), 'derivatives')

# Check bytes, not just file extensions or HTTP headers. Never follow uploaded links.
if not host.startswith('docs.'):
    import os
    def verify_rasters(directory):
        count = 0
        for file in directory.rglob('*'):
            assert file.suffix.lower() not in {'.png','.jpg','.jpeg','.gif','.webp'}, file.name
            if file.suffix != '.avif':
                continue
            with os.fdopen(os.open(file, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), 'rb') as src:
                assert src.read(12)[4:] in (b'ftypavif', b'ftypavis'), file.name
            count += 1
        assert count, directory
        print(directory.name, count, 'AVIF headers verified')
    verify_rasters(Path(root) / 'v')
    verify_rasters(Path('/var/lib/miropencart/storage/public/images'))
