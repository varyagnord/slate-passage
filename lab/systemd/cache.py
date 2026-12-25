"""Snapshot approved pilot baselines by hash. Run as root outside the worker."""
import hashlib
import json
import os
import re
import subprocess
from pathlib import Path

root = Path('/var/lib/miropencart/releases')
cache = Path('/var/cache/miro-baselines')
query = """SELECT json_build_array(f.storage_key,f.sha256_hex)
 FROM module_release_files f JOIN module_releases r ON f.release_id=r.id
 JOIN modules m ON m.id=r.module_id WHERE m.slug IN ('strizh','strizh-lite')
 AND r.release_status='approved' AND m.seller_id=:'owner'::uuid
 AND (m.current_version=r.version OR EXISTS (SELECT FROM release_candidates c
 WHERE c.module_id=m.id AND c.previous_version=r.version
 AND coalesce(c.background,c.state) IN ('queued','running')))"""
rows = subprocess.check_output(['podman','exec','-i','miropencart-db','sh','-c',
    'exec psql -XAt -v ON_ERROR_STOP=1 -U "$POSTGRES_USER" -d "$POSTGRES_DB" -v owner="$1"',
    'cache',Path('/etc/miropencart/lab-owner').read_text().strip()],input=query.encode(),timeout=20)
keep = set()
for row in rows.splitlines():
    key, digest = json.loads(row)
    if not re.fullmatch(r'[a-f0-9]{64}',digest) or not re.fullmatch(r'(?:[\w-][\w.-]*/)?[\w-][\w.-]*\.zip',key,re.ASCII):
        raise ValueError('invalid archive reference')
    target = cache / (digest+'.zip')
    keep.add(target)
    if target.exists():
        continue
    fd = os.open(root,os.O_DIRECTORY|os.O_NOFOLLOW)
    try:
        if '/' in key:
            directory, key = key.split('/')
            sub = os.open(directory,os.O_DIRECTORY|os.O_NOFOLLOW,dir_fd=fd)
            os.close(fd)
            fd = sub
        with os.fdopen(os.open(key,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK,dir_fd=fd),'rb') as src:
            data = src.read(33554433)
    finally:
        os.close(fd)
    if len(data)>33554432 or hashlib.sha256(data).hexdigest()!=digest:
        raise ValueError('baseline integrity')
    tmp = target.with_suffix('.tmp')
    tmp.write_bytes(data)
    tmp.chmod(0o640)
    tmp.replace(target)
for file in cache.glob('*.zip'):
    if file not in keep:
        file.unlink()
