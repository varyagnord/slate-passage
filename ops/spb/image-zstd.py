#!/usr/bin/env python3
"""Stage a single-platform Docker image on SPB. Never switch the running service."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import os
import fcntl
import hashlib
import io
import json
from pathlib import Path
import re
import shlex
import shutil
import stat
import subprocess as sp
import sys
import tarfile
import tempfile

BASE = 'localhost/miropencart:spb'
MAX_LAYER = 512 << 20


def require(ok, message):
    if not ok:
        raise ValueError(message)


def digest(value):
    value = value.removeprefix('sha256:')
    require(re.fullmatch('[a-f0-9]{64}', value), 'invalid SHA-256')
    return value


def check(path, expected):
    with path.open('rb') as f:
        require(hashlib.file_digest(f, 'sha256').hexdigest() == digest(expected),
                'hash mismatch for ' + expected)


def info(engine, image):
    row = json.loads(sp.check_output([engine, 'image', 'inspect', image]))[0]
    return dict(id=digest(row['Id']), layers=[digest(h) for h in row['RootFS']['Layers']])


def export(engine, image, folder, wanted):
    if not wanted:
        return
    archive = folder / 'export.tar'
    sp.run([engine, 'save', '-o', archive, image['id']], check=True)
    with tarfile.open(archive, 'r:') as src:
        manifest, = json.load(src.extractfile('manifest.json'))
        pairs = list(zip(manifest['Layers'], image['layers'], strict=True))
        pairs.append((manifest['Config'], image['id']))
        for name, key in pairs:
            if key not in wanted:
                continue
            member = src.getmember(name)
            require(member.isfile() and member.size <= MAX_LAYER, 'unexpected layer')
            with src.extractfile(member) as f, (folder / key).open('wb') as out:
                shutil.copyfileobj(f, out)
            check(folder / key, key)
    archive.unlink()


def space_budget(size, same_disk):
    # The export is deleted before assembly. Retire input layers as they are
    # appended. Keep two additional image sizes for Podman and 2 GiB in reserve.
    work = 2 * size + (128 << 20)
    # Import overlaps only with the assembled archive. Recheck before podman load.
    # The 128 MiB scratch allowance belongs to assembly only. At import we
    # use the actual archive length (including tar headers) in preflight.
    peak = max(work, 3 * size) if same_disk else 2 * size
    return (2 << 30) + peak, work


def reserve_stage(image, record=Path('/var/lib/miro-archived-images.json')):
    # Called under the switch lock. A retry left by a previous interrupted
    # cleanup must not remove this build between import and activation.
    if not record.exists():
        return
    ids = json.loads(record.read_text())
    require(isinstance(ids, list) and ids and all(isinstance(k, str) and
            re.fullmatch('[a-f0-9]{64}', k) for k in ids), 'invalid archive record')
    if image in ids[1:]:
        tmp = record.with_suffix('.tmp')
        tmp.write_text(json.dumps([ids[0], *(k for k in ids[1:] if k != image)]))
        tmp.replace(record)


def preflight(size, loading=False):
    store = Path('/var/lib/containers/storage')
    tmp = Path("/var/tmp")
    shared = store.stat().st_dev == tmp.stat().st_dev
    required, work = space_budget(size, shared and not loading)
    free = shutil.disk_usage(store).free
    require(free >= required,
            f'Not enough Podman space: {free >> 20} MiB available, '
            f'need {(required + 1048575) >> 20} MiB including reserve')
    if not loading and not shared:
        require(shutil.disk_usage(tmp).free >= work,
                f'Not enough scratch space, need {work >> 20} MiB')


def receive(folder, apply):
    # The control line contains only hashes, lengths and reference hashes.
    stream = sys.stdin.buffer
    header = json.loads(stream.readline(65536))
    preflight(header['size'])
    image = digest(header['id'])
    layers = [digest(h) for h in header['layers']]
    require(0 < len(layers) <= 64, 'invalid layer count')
    base = info('podman', BASE)
    require(base['id'] == header['base'], 'base changed, retry')
    needed = set(layers) - set(header['parts'])
    needed.update(digest(ref) for _, ref in header['parts'].values() if ref)
    require(needed <= set(base['layers']), 'unknown reference')
    export('podman', base, folder, needed)
    for h, (size, ref) in header['parts'].items():
        require(digest(h) in [image, *layers] and 0 < size <= MAX_LAYER+1048576, 'invalid part')
        packed = folder / 'part.zst'
        with packed.open('wb') as out:
            while size:
                buf = stream.read(min(size, 1 << 20))
                require(buf, 'truncated transfer')
                out.write(buf)
                size -= len(buf)
        args = ['--patch-from=' + str(folder / digest(ref))] if ref else []
        sp.run(['zstd', '-qd', '-M256MB', *args, packed, '-o', folder / h], check=True)
        check(folder / h, h)
        packed.unlink()
    require(not stream.read(1), 'extra data')
    check(folder / image, image)
    cfg = json.loads((folder / image).read_bytes())
    require(cfg['rootfs']['diff_ids'] == ['sha256:'+h for h in layers], 'layer order mismatch')
    for ref in needed - set(layers):
        (folder / ref).unlink()
    tag = 'localhost/miropencart:stage-' + image[:16]
    archive = folder / 'docker.tar'
    with tarfile.open(archive, 'w') as dst:
        manifest = json.dumps([dict(Config=image+'.json', RepoTags=[tag],
                                    Layers=[h+'.tar' for h in layers])]).encode()
        record = tarfile.TarInfo('manifest.json')
        record.size = len(manifest)
        dst.addfile(record, io.BytesIO(manifest))
        dst.add(folder / image, image+'.json')
        for h in dict.fromkeys(layers):
            dst.add(folder / h, h+'.tar')
            (folder / h).unlink()
    if apply:
        with open('/run/lock/miro-switch.lock', 'a') as switch:
            fcntl.flock(switch, fcntl.LOCK_EX | fcntl.LOCK_NB)
            require(info('podman', BASE)['id']==base['id'], 'server changed during transfer')
            preflight(archive.stat().st_size, loading=True)
            reserve_stage(image)
            sp.run(['podman', 'load', '-i', archive], check=True)
            require(info('podman', tag)['id'] == image, 'loaded image ID mismatch')
    print('staged' if apply else 'verified', image, flush=True)


def check_host():
    fs = sp.check_output(['stat', '-f', '-c', '%T', '/var/tmp'], text=True).strip()
    require(fs in ('ext2/ext3', 'xfs', 'btrfs'), 'need disk-backed /var/tmp')
    mem = Path('/proc/meminfo').read_text()
    available = re.search(r'^MemAvailable:\s+(\d+) kB', mem, re.M)
    require(available and int(available[1]) >= 1024 * 1024, 'less than 1 GiB available RAM')
    pressure = Path('/proc/pressure/memory').read_text()
    full = re.search(r'^full avg10=([0-9.]+)', pressure, re.M)
    require(full and float(full[1]) < 1, 'current memory pressure too high')


def receive_on_disk(apply):
    check_host()
    with tempfile.TemporaryDirectory(dir='/var/tmp', prefix='miro-image-') as d:
        os.environ['TMPDIR'] = d
        receive(Path(d), apply)


# Local sender below
def remote(host, statement, *, limited=False):
    # Small receiver travels over the authenticated SSH connection. No remote installation.
    code = Path(__file__).read_text().partition('\n# Local sender below')[0] + '\n' + statement
    # A fixed transient unit name serialises receivers across workstations.
    # Fail closed if systemd cannot provide the constrained worker.
    prefix = ['systemd-run', '--quiet', '--pipe', '--wait', '--collect',
              '--unit=miro-image-receive', '--property=MemoryHigh=384M',
              '--property=MemoryMax=640M', '--property=MemorySwapMax=0',
              '--property=CPUQuota=80%', '--property=IOWeight=10',
              '--property=Nice=12', '--property=RuntimeMaxSec=900'] if limited else []
    return ['ssh','-T','-oBatchMode=yes','-oCompression=no',host,
            shlex.join(prefix + ['python3','-c',code])]


def maintain_backups():
    # Explicit, machine-local opt-in. Run the installed unit, never an arbitrary hook.
    marker = Path.home() / '.config/miro-spb-archive/before-load'
    if os.path.lexists(marker):
        meta = marker.lstat()
        require(stat.S_ISREG(meta.st_mode) and marker.resolve() == marker and
                meta.st_uid == os.geteuid() and meta.st_nlink == 1 and not meta.st_mode & 0o077
                and meta.st_size == 8 and marker.read_bytes() == b'enabled\n',
                'invalid SPB backup opt-in')
        sp.run(['systemctl', '--user', 'start', 'miro-spb-backups.service'], check=True)


def send(args, folder):
    if args.load:
        # Match bytes from an isolated committed tree, even if a tag was moved
        # or someone put the correct revision label on a different image.
        import runpy
        require(args.host == 'spb', 'production load requires the spb alias')
        release = runpy.run_path(str(Path(__file__).with_name('main_release.py')))
        revision, args.image = release['build'](args.image)
        maintain_backups()
    image = info('docker', args.image)
    size = int(sp.check_output(['docker','inspect','--type=image','--format','{{.Size}}',args.image]))
    base = json.loads(sp.check_output(remote(args.host,
        f"check_host(); base=info('podman', BASE); base['size']=max({size},int(sp.check_output(['podman','image','inspect','--format','{{{{.Size}}}}',BASE]))); preflight(base['size']); print(json.dumps(base))")))
    changed = set(image['layers']) - set(base['layers'])
    if image['id'] == base['id']:
        print('Already active, 0 data bytes')
        return
    export('docker', image, folder, changed | {image['id']})
    refs = {h:b for h,b in zip(image['layers'],base['layers']) if h in changed and b not in changed}
    if refs and sp.run(['docker','image','inspect',base['id']],stdout=sp.DEVNULL,stderr=sp.DEVNULL).returncode == 0:
        export('docker', base, folder, set(refs.values()))
    header = dict(**image,base=base['id'],parts={})
    def compress(h):
        path = folder / h
        ref = refs.get(h)
        size = path.stat().st_size
        if not ref or not (folder/ref).exists() or size < 65536 or max(size,(folder/ref).stat().st_size)>128<<20:
            ref = None
        options = ['--patch-from='+str(folder/ref)] if ref else []
        packed = folder / (h+'.zst')
        sp.run(['zstd','-q','--ultra','-'+str(args.level),'-T4',*options,path,'-o',packed],check=True)
        print(h[:12], 'delta' if ref else 'zstd', size, '->', packed.stat().st_size,flush=True)
        return h, [packed.stat().st_size, ref]

    # Large dictionaries can cost over 1 GiB per encoder at level 22.
    jobs = sorted(changed | {image['id']}, key=lambda h: -(folder/h).stat().st_size)
    with ThreadPoolExecutor(max_workers=args.workers) as pool:
        header['parts'] = dict(pool.map(compress, jobs))
    header['size'] = base['size']
    print('Compressed payload:',sum(n for n,_ in header['parts'].values()),flush=True)
    if args.load:
        release['clean_main'](revision)
    command = f'receive_on_disk({args.load})'
    with sp.Popen(remote(args.host,command,limited=True),stdin=sp.PIPE) as proc:
        with proc.stdin as stream:
            stream.write(json.dumps(header).encode()+b'\n')
            for h in header['parts']:
                with (folder/(h+'.zst')).open('rb') as src:
                    shutil.copyfileobj(src,stream)
        require(proc.wait()==0,'remote verification failed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('image')
    parser.add_argument('--host',default='spb')
    parser.add_argument('--level',type=int,choices=range(1,23),default=22)
    parser.add_argument('--workers',type=int,choices=(1,2),default=2)
    parser.add_argument('--load',action='store_true',help='load under a separate staging tag after verification')
    args = parser.parse_args()
    require(re.fullmatch('[A-Za-z0-9][A-Za-z0-9_.-]*',args.host),'expected SSH alias')
    require(not args.image.startswith('-'),'invalid image')
    # Docker archives can exceed per-user quotas on tmpfs.
    cache = Path(os.environ.get('XDG_CACHE_HOME',Path.home()/'.cache')) / 'miro-image'
    cache.mkdir(parents=True,exist_ok=True,mode=0o700)
    with tempfile.TemporaryDirectory(dir=cache) as work:
        send(args,Path(work))
