"""Install a separate, hash-verified Z-Image Base snapshot without duplicating Turbo."""
import fcntl
import json
import os
from pathlib import Path
import sys
sys.path.insert(0,str(Path(__file__).resolve().parent))
import fetch

def main():
    manifest=json.loads((fetch.BASE/'z-base.lock.json').read_text())
    turbo=next(i for i in json.loads((fetch.BASE/'models.lock.json').read_text()) if i['profile']=='z')
    revision=manifest['revision']
    target=fetch.ROOT/'base'/revision
    target.mkdir(parents=True,exist_ok=True)
    with (target/'.lock').open('a') as lock:
        fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
        for name,size,digest in manifest['files']:
            src=fetch.ROOT/'z'/turbo['revision']/name
            dst=target/name
            if [name,size,digest] in turbo['files'] and not dst.exists():
                if not fetch.valid(src,size,digest):
                    raise ValueError(f'Invalid shared asset {name}')
                dst.parent.mkdir(parents=True,exist_ok=True)
                os.link(src,dst)
            else:
                fetch.receive(f'https://huggingface.co/Tongyi-MAI/Z-Image/resolve/{revision}/{name}',dst,size,digest)
        (target/'.ready').write_text(revision)

if __name__=='__main__':
    main()
