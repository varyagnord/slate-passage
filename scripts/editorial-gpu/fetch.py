"""Resumable single-stream download of pinned Diffusers snapshots, with offline verification."""
import fcntl
import hashlib
import json
import os
import runtime
from pathlib import Path
import shutil
import subprocess
import time

BASE = Path(__file__).resolve().parent
ROOT = BASE.parent / 'models'
RESERVE = 26 * 1024**3


def digest(path, git):
    h = hashlib.sha1() if git else hashlib.sha256()
    if git:
        h.update(f'blob {path.stat().st_size}\0'.encode())
    with path.open('rb') as stream:
        return hashlib.file_digest(stream, lambda: h).hexdigest()


def valid(path, size, expected):
    return path.is_file() and path.stat().st_size == size and digest(path, len(expected)==40) == expected


def receive(url, out, size, expected):
    out.parent.mkdir(parents=True, exist_ok=True)
    if valid(out, size, expected):
        return
    part = out.with_name(out.name+'.part')
    delay = 4
    while True:
        n = part.stat().st_size if part.exists() else 0
        if n >= size:
            if valid(part, size, expected):
                part.replace(out)
                print('verified', out.relative_to(ROOT), size, flush=True)
                return
            print('checksum mismatch; restarting only this object', out.name, flush=True)
            part.unlink()
            time.sleep(20)
            continue
        if shutil.disk_usage(ROOT).free < RESERVE + size - n:
            print('disk reserve reached; waiting', flush=True)
            time.sleep(600)
            continue
        print('resume', out.relative_to(ROOT), n, '/', size, flush=True)
        args = ['curl','-q','--proto','=https','--proto-redir','=https','-fsL',
                '--connect-timeout','30','--speed-limit','1','--speed-time','180',
                '--max-filesize',str(size),'--continue-at','-','--output',str(part),
                '--write-out','%{http_code}',url+('?download=true&attempt='+str(int(time.time())) if url.startswith('https://huggingface.co/') else '')]
        result = subprocess.run(args,capture_output=True,text=True)
        if part.exists() and part.stat().st_size > n:
            delay=4
            continue
        print('retry',out.name,result.returncode,result.stdout,delay,flush=True)
        time.sleep(delay)
        delay=min(delay*2,300)


def ensure_snapshot(folder, plan):
    packed = folder / 'transformer'
    if plan['profile'] == 'z':
        from model_cache import layout
        packed = layout(folder)
    compact = packed != folder/'transformer'
    if compact:
        manifest = json.loads((BASE/'z-bf16.lock.json').read_bytes())['files']
        if not all(valid(packed/k,*item) for k,item in manifest.items()):
            raise RuntimeError("Invalid BF16 cache digest")
    g128 = plan["profile"] == "edit" and (BASE/"edit-g128-only").is_file()
    if g128:
        import edit_int8 as codec
        for steps in (8, 4, 40):
            directory = codec.folder(ROOT.parent, steps)
            info = codec.select(directory, codec.profile(folder, steps),
                                BASE/f"edit-int8-{steps}.sha256")
            for i in range(61):
                file = codec.verified_chunk(directory, info, i)
                with file.open("rb") as stream:
                    os.posix_fadvise(stream.fileno(),0,0,os.POSIX_FADV_DONTNEED)
    retained = []
    for name,size,expected in plan['files']:
        if Path(name).is_absolute() or '..' in Path(name).parts:
            raise ValueError(name)
        if g128 and name.startswith('transformer/') and name.endswith(('.safetensors','.safetensors.index.json')):
            continue
        if compact and name.startswith('transformer/'):
            continue
        url=f"https://huggingface.co/{plan['model']}/resolve/{plan['revision']}/{name}"
        receive(url,folder/name,size,expected)
        retained.append((name,size,expected))
    runtime.verify_snapshot(folder, dict(plan,files=retained))
    if compact:
        runtime.verify_snapshot(packed, {'files': [(k,*item) for k,item in manifest.items()]})


def main():
    ROOT.mkdir(exist_ok=True)
    with (ROOT/'.lock').open('w') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        for plan in json.loads((BASE/'models.lock.json').read_text()):
            folder=ROOT/plan['profile']/plan['revision']
            ready=folder/'.ready'
            ready.unlink(missing_ok=True)
            ensure_snapshot(folder, plan)
            ready.write_text(plan['revision'])
            if plan['profile'] == 'z':
                try:
                    runtime.prepare(BASE, ROOT, RESERVE, receive, digest)
                except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
                    print('runtime unavailable; continuing snapshots', error, flush=True)
            print('ready',plan['profile'],flush=True)


if __name__ == '__main__':
    main()
