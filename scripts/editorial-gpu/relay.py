"""One private queue on Red. Only draft scenes and opaque leases cross the link."""
import json
import os
from pathlib import Path
import re
import time
from urllib.request import build_opener, HTTPRedirectHandler, ProxyHandler, Request
from urllib.error import HTTPError
import uuid
import sys
sys.path.insert(0, str(Path(__file__).resolve().parent))
import art_queue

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
        local = info.get('local', [])
        active = time.time()-info['start']<1140
        if not active and Path('/run/miro-art-window').exists():
            return
        if not active:
            art_queue.finish(home,key,local,run,False)
        if active:
            if not (run/'.complete').is_file():
                if not run.exists() and not Path('/run/miro-art-window').exists():
                    print(key)
                return
            art_queue.finish(home,key,local,run,True)
            for i,(job,lease) in enumerate(info['tickets'],start=len(local)):
                try:
                    post('result/'+str(uuid.UUID(job)),(run/f'cover-{i}.avif').read_bytes(),lease)
                except HTTPError as e:
                    if e.code not in (404,409):
                        raise
        (home/'jobs'/(key+'.json')).unlink(missing_ok=True)
        if info.get('edit'):
            for ext in ('.avif','.txt'):
                (home/'jobs'/(key+ext)).unlink(missing_ok=True)
            (run/'stats.json').unlink(missing_ok=True)
        pending.unlink()
        # The server now owns the private preview. Remove only our known output files.
        if run.is_dir() and not run.is_symlink():
            for i in range(len(local)+len(info["tickets"])):
                for name in (f"cover-{i}.avif",f"timing-{i}.json"):
                    (run/name).unlink(missing_ok=True)
            (run/"load.json").unlink(missing_ok=True)
            (run/".complete").unlink(missing_ok=True)
            if not any(run.iterdir()):
                run.rmdir()
        return
    if Path('/run/miro-art-window').exists():
        return
    profile=os.environ.get("MIRO_ART_PROFILE","z")
    if profile != "z":
        raise ValueError("Invalid editorial model")
    plans=json.loads((home/"bin/models.lock.json").read_bytes())
    revision=next(p["revision"] for p in plans if p["profile"]=="z")
    if (home/"models/z"/revision/".ready").read_text().strip()!=revision:
        raise RuntimeError("Z-Image not verified")
    key=uuid.uuid4().hex
    # Do not lease a market batch while a long edit is executing.
    turn = home/'jobs'/'after-edit'
    if turn.exists():
        turn.unlink()
    else:
        editing=art_queue.claim_edit(home,key)
        if editing:
            job,prompt,source=editing
            (home/'jobs'/(key+'.avif')).write_bytes(source)
            (home/'jobs'/(key+'.txt')).write_text(prompt)
            turn.touch()
            store(pending,dict(start=time.time(),key=key,tickets=[],local=[job],edit=True))
            print(key)
            return
    try:
        rows=post('claim')
    except OSError:
        if not (home/'jobs/images.sqlite').exists():
            raise
        print("Editorial claim unavailable",file=sys.stderr)
        rows=[]
    if not isinstance(rows,list) or len(rows)>6:
        raise ValueError("Invalid editorial batch")
    local=art_queue.claim(home,key)
    if not (rows or local):
        return
    request=dict(profile=profile,briefs=[r[1] for r in local]+[r[2] for r in rows])
    if local:
        request['plain']=len(local)
    store(home/'jobs'/(key+'.json'),request)
    store(pending,dict(start=time.time(),key=key,tickets=[r[:2] for r in rows],local=[r[0] for r in local]))
    print(key)

if __name__=='__main__':
    tick()
