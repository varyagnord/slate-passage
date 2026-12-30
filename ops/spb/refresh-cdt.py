#!/usr/bin/env python3
"""Reconcile the running storefront with its immutable Caddy dictionary bundle."""
from contextlib import contextmanager, redirect_stdout
import fcntl
import hashlib
import io
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import subprocess as sp
import sys
import tempfile
import time
import urllib.request

HERE = Path(__file__).resolve().parent
CDT = runpy.run_path(str(HERE / 'static-cdt.py'))
MANIFEST = '.asset-manifest.json'
ROOT = Path('/var/lib/miro-cdt')
STATE = ROOT / 'state'
SITE = Path('/etc/caddy/miropencart.caddy')
STATUS = STATE / 'verified.json'
PENDING = STATE / 'pending.json'
HOSTS = ('https://miropencart.ru', 'https://docs.miropencart.ru')
IMPORT = re.compile(rb'(?m)^([ \t]*import[ \t]+)(?:miro-static-[a-z0-9-]+\.caddy|/var/lib/miro-cdt/auto-[0-9a-f]{24}/static\.caddy)$')
NAME = re.compile(r'auto-[0-9a-f]{24}')


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def command(*args, **kwargs):
    return sp.check_output(args, timeout=60, **kwargs).strip()


def atomic(path, data, mode=0o600):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as f:
        f.write(data)
        os.fchmod(f.fileno(), mode)
        f.flush()
        os.fsync(f.fileno())
    os.replace(f.name, path)
    fd = os.open(path.parent, os.O_DIRECTORY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def read(path):
    return json.loads(path.read_bytes()) if path.exists() else {}


def running():
    record = command('podman', 'inspect', '--type', 'container', '--format',
                     '{{.Id}} {{.Image}} {{.State.Running}}', 'miropencart').decode()
    require(re.fullmatch('[a-f0-9]{64} [a-f0-9]{64} true', record), 'app not running')
    return record.split()[:2]


def ready(identity):
    for _ in range(30):
        try:
            with urllib.request.urlopen('http://127.0.0.1:18087/readyz', timeout=3) as r:
                if r.status == 200:
                    break
        except OSError:
            pass
        time.sleep(2)
    else:
        raise RuntimeError('app readiness timeout')
    require(running() == identity, 'container changed')


def history(current, prior, work):
    """Keep the last distinct announced version of each resource across unrelated releases."""
    assets = CDT['manifest'](current)
    latest = CDT['manifest'](prior / 'latest') if prior else {}
    older = CDT['manifest'](prior / 'older') if prior else {}
    for kind in ('latest', 'older'):
        root = work / kind
        root.mkdir()
        entries = {}
        for key, target in assets.items():
            src = target
            if kind == 'older':
                src = latest.get(key)
                if src and src[2] == target[2]:
                    src = older.get(key)
                if not src or src[2] == target[2]:
                    continue
            else:
                sizes = [Path(str(src[1]) + ext).stat().st_size for ext in ('.br', '.zst')
                         if Path(str(src[1]) + ext).is_file()]
                if len(sizes) != 2 or not 1024 <= min(sizes) < src[1].stat().st_size:
                    continue
            path = root / src[0][8:]
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(src[1].read_bytes())
            entries[key] = src[0]
        (root / MANIFEST).write_text(json.dumps(entries, sort_keys=True))


def caddy(action):
    pid = command('systemctl', 'show', '-p', 'MainPID', '--value', 'caddy').decode()
    require(pid.isdigit() and int(pid) > 1, 'Caddy unavailable')
    env = dict(x.split(b'=', 1) for x in Path('/proc', pid, 'environ').read_bytes().split(b'\0') if x)
    return command('/usr/bin/caddy', action, '--config', '/etc/caddy/Caddyfile',
                   '--adapter', 'caddyfile', env=env, stderr=sp.PIPE)


def synced():
    with urllib.request.urlopen('http://127.0.0.1:2019/config/', timeout=5) as response:
        require(json.load(response) == json.loads(caddy('adapt')), 'Caddy config drift')


def apply():
    caddy('validate')
    caddy('reload')
    synced()


def route(site, name):
    require(NAME.fullmatch(name) and len(IMPORT.findall(site)) == 1, 'ambiguous CDT import')
    return IMPORT.sub(lambda m: m[1] + str(ROOT / name / 'static.caddy').encode(), site)


def recover():
    pending = read(PENDING)
    if not pending:
        return
    if read(STATUS).get('transaction') != pending['transaction']:
        old = pending['site'].encode()
        require(SITE.read_bytes() in (old, route(old, pending['bundle'])), 'concurrent Caddy edit')
        atomic(SITE, old, 0o644)
        apply()
        print('restored previous Caddy import')
    PENDING.unlink()


def publish(bundle, verify, status):
    synced()
    old = SITE.read_bytes()
    new = route(old, bundle.name)
    if old != new:
        record = dict(transaction=status['transaction'], site=old.decode(), bundle=bundle.name)
        atomic(PENDING, json.dumps(record).encode())
    try:
        if old != new:
            require(SITE.read_bytes() == old, 'concurrent Caddy edit')
            atomic(SITE, new, 0o644)
            apply()
        verify()
        require(SITE.read_bytes() == new, 'CDT import changed')
        synced()
        status["verified_at"] = int(time.time())
        atomic(STATUS, json.dumps(status, sort_keys=True).encode())
    finally:
        recover()


@contextmanager
def preview(bundle):
    # The validation server must never clean the live daemon's certificate storage.
    with tempfile.TemporaryDirectory(dir='/run', prefix='miro-cdt-preview-') as home:
        shutil.chown(home, user='caddy', group='caddy')
        with preview_server(bundle, home) as url:
            yield url


@contextmanager
def preview_server(bundle, home):
    url = 'http://127.0.0.1:48971'
    config = ('{\n admin off\n auto_https off\n persist_config off\n}\n'
              + url + ' {\n import ' + str(bundle / 'static.caddy') +
              '\n reverse_proxy 127.0.0.1:18087\n}\n')
    proc = sp.Popen(['/usr/bin/caddy', 'run', '--config', '-', '--adapter', 'caddyfile'],
                    user='caddy', group='caddy', extra_groups=[], stdin=sp.PIPE,
                    env={'HOME': home, 'PATH': '/usr/bin:/bin'}, cwd='/')
    try:
        proc.stdin.write(config.encode())
        proc.stdin.close()
        for _ in range(50):
            require(proc.poll() is None, 'preview exited')
            try:
                with urllib.request.urlopen(url + '/readyz', timeout=2) as r:
                    if r.status == 200:
                        break
            except OSError:
                pass
            time.sleep(.2)
        else:
            raise RuntimeError('preview readiness timeout')
        yield url
        require(proc.poll() is None, 'preview interrupted')
    finally:
        proc.terminate()
        proc.wait(timeout=10)


def test(bundle, current, url):
    sp.run(['/usr/bin/python3', '-I', HERE / 'verify-cdt.py', bundle, url, current],
           check=True, timeout=120)


def collect(keep):
    for path in ROOT.iterdir():
        if NAME.fullmatch(path.name) and path.name not in keep and not path.is_symlink():
            shutil.rmtree(path)
    for path in STATE.glob('auto-*.tar.zst'):
        if NAME.fullmatch(path.name[:-8]) and path.name[:-8] not in keep:
            path.unlink()


def identical(bundle, prior):
    """Compare normalized routes and the actual payloads before skipping a shared reload."""
    if not prior.is_dir() or not (prior / 'static.caddy').is_file():
        return False
    if {p.name for p in bundle.iterdir()} != {p.name for p in prior.iterdir()}:
        return False
    for path in bundle.iterdir():
        expected = path.read_bytes()
        if path.name == 'static.caddy':
            expected = expected.replace(str(bundle).encode(), str(prior).encode())
        if (prior / path.name).read_bytes() != expected:
            return False
    return True


def refresh(work, identity, status):
    ready(identity)
    cid, image = identity
    current = work / 'current'
    current.mkdir()
    for part in (MANIFEST, 'v'):
        command('podman', 'cp', cid + ':/app/static/' + part, current)
    require(not any(p.is_symlink() for p in current.rglob('*')), 'asset symlink')
    digest = hashlib.sha256((current / MANIFEST).read_bytes()).hexdigest()
    prior = None
    last = status.get('bundle')
    if last:
        require(NAME.fullmatch(last), 'invalid previous bundle')
        prior = work / 'prior'
        prior.mkdir()
        command('tar', '--zstd', '-xf', STATE / (last + '.tar.zst'), '-C', prior)
    elif (STATE / 'seed.tar.zst').exists():
        prior = work / 'prior'
        prior.mkdir()
        command('tar', '--zstd', '-xf', STATE / 'seed.tar.zst', '-C', prior)
    history(current, prior, work)
    name = 'auto-' + os.urandom(12).hex()
    bundle = ROOT / name
    # Keep every Caddy root immutable, including during rollback.
    with redirect_stdout(io.StringIO()):
        CDT['build'](current, work / 'older', bundle, str(bundle), workers=1,
                     reuse=ROOT / last if last else None)
    for file in bundle.iterdir():
        file.chmod(0o644)
    bundle.chmod(0o755)
    previous = last
    if last and status['manifest'] == digest and identical(bundle, ROOT / last):
        bundle = ROOT / last
        previous = status.get('previous')
        print('identical static content, retaining the existing Caddy bundle')
    else:
        command('tar', '--zstd', '-cf', STATE / (name + '.tar.zst'), '-C', work, 'latest', 'older')
    with preview(bundle) as url:
        test(bundle, current, url)
    ready(identity)

    def verify():
        for host in HOSTS:
            test(bundle, current, host)
            sp.run(["/usr/bin/python3", "-I", HERE / "verify-cache.py", current, host], check=True, timeout=90)
        ready(identity)

    record = dict(transaction=name, bundle=bundle.name, previous=previous, container=cid, image=image,
                  manifest=digest)
    publish(bundle, verify, record)
    print('verified', image, digest, bundle.name)


def main():
    require(__debug__, 'verification requires assertions')
    with (STATE / 'lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        recover()
        status = read(STATUS)
        identity = running()
        if '--check' in sys.argv:
            require(not (STATE / 'force').exists(), 'CDT refresh pending')
            require([status.get('container'), status.get('image')] == identity, 'CDT not verified')
            require(route(SITE.read_bytes(), status['bundle']) == SITE.read_bytes(), 'wrong import')
            synced()
            print(json.dumps(status))
            return
        if status.get('container') == identity[0] and '--force' not in sys.argv and not (STATE / 'force').exists():
            if route(SITE.read_bytes(), status['bundle']) == SITE.read_bytes():
                return
        synced()
        require(shutil.disk_usage(ROOT).free > 512 << 20, 'insufficient space')
        require(int(re.search(r'MemAvailable:\s+(\d+)', Path('/proc/meminfo').read_text())[1])
                > 512 * 1024, 'low available memory')
        for stale in STATE.glob('work-*'):
            if stale.is_dir() and not stale.is_symlink():
                shutil.rmtree(stale)
        try:
            with tempfile.TemporaryDirectory(dir=STATE, prefix='work-') as work:
                refresh(Path(work), identity, status)
                (STATE / 'force').unlink(missing_ok=True)
        finally:
            if not PENDING.exists():
                saved = read(STATUS)
                keep = {saved.get('bundle'), saved.get('previous')}
                keep.update(p.name for p in ROOT.glob('auto-*') if str(p).encode() in SITE.read_bytes())
                collect(keep)


if __name__ == '__main__':
    main()
