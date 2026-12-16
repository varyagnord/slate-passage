"""Read-only admission diagnostics for the two Red slots. Never drains or runs a model."""
import json
from pathlib import Path
import subprocess
import sys
import time


def counters():
    return {k:int(v) for k,v in (line.split() for line in Path('/proc/vmstat').read_text().splitlines())
            if k in ('pswpin','pswpout')}


def snapshot():
    before=counters()
    lines=subprocess.check_output(['nvidia-smi','--query-gpu=index,name,memory.free,pcie.link.width.current',
                                   '--format=csv,noheader,nounits'],text=True,timeout=10).splitlines()
    slots={}
    for line in lines:
        idx,name,free,width=map(str.strip,line.split(','))
        if idx not in ('0','1'):
            continue
        units=['qwen4-red@'+idx,'qwen4-bridge@'+idx,'ollama-gpu'+idx]
        states=subprocess.run(['systemctl','is-active',*units],capture_output=True,timeout=10,text=True)
        slots[idx]=dict(name=name,free_mib=int(free),width=int(width),active=states.returncode==0
                        and states.stdout.split()==['active']*len(units))
    time.sleep(3)
    after=counters()
    ram=int(next(line.split()[1] for line in Path('/proc/meminfo').read_text().splitlines()
                 if line.startswith('MemAvailable:')))//1024
    return dict(slots=slots,available_mib=ram,swap_pages=sum(after[k]-v for k,v in before.items()))


def blockers(data):
    problems=[]
    for i in ('0','1'):
        gpu=data['slots'].get(i)
        if not gpu or not gpu['active'] or '3090' not in gpu['name']:
            problems.append('slot '+i+' unavailable or changed')
    if data['swap_pages']!=0:
        problems.append('swap I/O during sample')
    if data['available_mib']<20480:
        problems.append('less than provisional 20 GiB available')
    return problems


if __name__=='__main__':
    data=snapshot()
    data['local_blockers']=blockers(data)
    data['launch_authorized']=False
    data['missing_proof']=['shared routing lease','GPU1 load acceptance','drained streams and KV policy',
                           'tested recovery watchdog','licensed model digest and measured memory budget']
    print(json.dumps(data,indent=2))
    sys.exit(1 if data['local_blockers'] else 0)
