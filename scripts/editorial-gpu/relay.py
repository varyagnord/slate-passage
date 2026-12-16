"""One private queue on Red. Only draft scenes and opaque leases cross the link."""
import json
import os
from pathlib import Path
import re
import time
from urllib.request import build_opener, HTTPRedirectHandler, ProxyHandler, Request
from urllib.error import HTTPError
import uuid

home=Path.home()/'miro-art'
pending=home/'jobs'/'pending.json'
base='https://miropencart.ru/webhooks/editorial-art/'

class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self,*args):
        return None

def post(path,body=b'',lease=None):
    key=(home/'.worker-key').read_text().strip()
    if not re.fullmatch('[a-f0-9]{64}',key):
        raise ValueError('Bad key')
    headers={'Authorization':'Bearer '+key,'Content-Type':'application/octet-stream'}
    if lease:
        headers['X-Art-Lease']=str(uuid.UUID(lease))
    req=Request(base+path,data=body,headers=headers)
    with build_opener(ProxyHandler({}),NoRedirect()).open(req,timeout=25) as r:
        return json.loads(r.read(65536))

def store(path,value):
    tmp=path.with_suffix('.tmp')
    tmp.write_text(json.dumps(value))
    tmp.replace(path)

def tick():
    if pending.exists():
        info=json.loads(pending.read_bytes())
        key=uuid.UUID(info['key']).hex
        run=home/'results'/key
        if time.time()-info['start']<1140:
            if not (run/'.complete').is_file():
                if not run.exists() and not Path('/run/miro-art-window').exists():
                    print(key)
                return
            for i,(job,lease) in enumerate(info['tickets']):
                try:
                    post('result/'+str(uuid.UUID(job)),(run/f'cover-{i}.avif').read_bytes(),lease)
                except HTTPError as e:
                    if e.code not in (404,409):
                        raise
        (home/'jobs'/(key+'.json')).unlink(missing_ok=True)
        pending.unlink()
        # The server now owns the private preview. Remove only our known output files.
        if run.is_dir() and not run.is_symlink():
            for i in range(len(info["tickets"])):
                for name in (f"cover-{i}.avif",f"timing-{i}.json"):
                    (run/name).unlink(missing_ok=True)
            (run/"load.json").unlink(missing_ok=True)
            (run/".complete").unlink(missing_ok=True)
            if not any(run.iterdir()):
                run.rmdir()
        return
    if Path('/run/miro-art-window').exists():
        return
    profile=os.environ.get("MIRO_ART_PROFILE","flux")
    if profile not in ("flux","z"):
        raise ValueError("Invalid editorial model")
    if profile=="z":
        plans=json.loads((home/"bin/models.lock.json").read_bytes())
        revision=next(p["revision"] for p in plans if p["profile"]=="z")
        if (home/"models/z"/revision/".ready").read_text().strip()!=revision:
            raise RuntimeError("Z-Image not verified")
    rows=post('claim')
    if not rows:
        plans=json.loads((home/'bin/models.lock.json').read_bytes())
        z=next(x for x in plans if x['profile']=='z')
        marker=home/'models'/'z'/z['revision']/'.ready'
        if marker.is_file() and marker.read_text().strip()==z['revision'] and not (home/'results'/'compare').exists():
            print('compare')
        return
    key=uuid.uuid4().hex
    store(home/'jobs'/(key+'.json'),dict(profile=profile,briefs=[r[2] for r in rows]))
    store(pending,dict(start=time.time(),key=key,tickets=[r[:2] for r in rows]))
    print(key)

if __name__=='__main__':
    tick()
