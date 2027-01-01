"""Remote half of the SPB backup pull. No daemon, no user-supplied paths."""
from collections import Counter
from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess as sp
import sys
import tarfile
import tempfile
import time

ROOT = Path('/var/backups')
DAILY = Path('miropencart/daily')
DAILY_FILES = {'postgres.dump', 'files.tar.gz', 'config.tar.gz', 'SHA256SUMS'}
POINT_FILES = (DAILY_FILES - {'files.tar.gz'}) | {'files.restic'}
CREDENTIALS = Path('/etc/miropencart-backup')
RELEASE_FILES = {'db.dump', 'SHA256SUMS'}
KEEP_DAILY, KEEP_RELEASE = 5, 3


def require(ok, reason):
    if not ok:
        raise RuntimeError(reason)


def safe(path, directory, dev, private=True):
    s = path.lstat()
    kind = stat.S_ISDIR(s.st_mode) if directory else stat.S_ISREG(s.st_mode) and s.st_nlink == 1
    require(kind and s.st_uid == os.geteuid() and s.st_dev == dev and
            not (s.st_mode & (0o077 if private else 0o022)), 'unexpected type, owner, mode or links')
    return s


def select(root, now):
    dev = root.stat().st_dev
    for p in (root, root / DAILY.parent, root / DAILY):
        safe(p, True, dev, p != root)
    require(not any(root.glob('.miro-retiring-*')), 'interrupted move requires review')
    daily = sorted((root / DAILY).glob('[0-9]*'), reverse=True)
    # A same-day manual safety run must not displace a separate calendar day.
    protected_days = set(sorted({p.name[:8] for p in daily}, reverse=True)[:KEEP_DAILY])
    release = sorted(root.glob('miro-main.*'), key=lambda p: (p.lstat().st_mtime_ns, p.name),
                     reverse=True)
    groups = []
    for paths, pattern, keep, age, allowed in (
        (daily, r'[0-9]{8}-[0-9]{6}', KEEP_DAILY, 4 * 86400, DAILY_FILES),
        (release, r'miro-main\.[A-Za-z0-9]{8}', KEEP_RELEASE, 3600, RELEASE_FILES),
    ):
        for index, p in enumerate(paths):
            require(re.fullmatch(pattern, p.name), 'unexpected backup name')
            s = safe(p, True, dev)
            names = {f.name for f in p.iterdir()}
            schema = POINT_FILES if allowed == DAILY_FILES and names == POINT_FILES else allowed
            require(names == schema, 'unexpected backup contents')
            files = [safe(p / name, False, dev) for name in sorted(schema)]
            require(all(f.st_size for f in files), 'empty backup')
            newest = max(max(f.st_mtime, f.st_ctime) for f in [s, *files])
            protected = p.name[:8] in protected_days if allowed == DAILY_FILES else index < keep
            groups.append((p, not protected and newest <= now - age))
    return groups


def stamps(root, paths):
    dev = root.stat().st_dev
    result = {}
    for d in paths:
        safe(d, True, dev)
        for p in [d, *sorted(d.iterdir())]:
            s = safe(p, p == d, dev)
            result[str(p.relative_to(root))] = (
                s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns, s.st_mode)
    return result


def validated(d):
    # Check every checksum by known basename, never as an instruction to open an arbitrary path.
    expected = DAILY_FILES if d.parent.name == 'daily' else RELEASE_FILES
    if expected == DAILY_FILES and (d / 'files.restic').exists():
        expected = POINT_FILES
    check = d / 'SHA256SUMS'
    require(check.stat().st_size < 1024, 'invalid checksum file')
    remaining = expected - {'SHA256SUMS'}
    for line in check.read_text('ascii').splitlines():
        sha, sep, name = line.partition('  ')
        require(sep and name in remaining, 'unexpected checksum entry')
        with (d / name).open('rb') as src:
            require(hashlib.file_digest(src, 'sha256').hexdigest() == sha, 'backup checksum mismatch')
        remaining.remove(name)
    require(not remaining, 'incomplete checksums')
    for f in sorted(d.iterdir()):
        if f.suffix == '.dump':
            with f.open('rb') as src:
                sp.run(['podman', 'exec', '-i', '--user', 'postgres', 'miropencart-db',
                        'pg_restore', '--exit-on-error', '-f', '/dev/null'],
                       stdin=src, check=True, timeout=300)
        elif f.suffix == '.gz':
            sp.run(['tar', '-tzf', f], stdout=sp.DEVNULL, check=True, timeout=300)


def quiet(paths):
    prefixes = tuple(str(p) + '/' for p in paths)
    names = {str(p) for p in paths}

    def busy(target):
        return target in names or target.startswith(prefixes)
    with open('/proc/self/mountinfo') as mounts:
        require(not any(busy(f) for line in mounts for f in line.split()[3:5]), 'mounted backup')
    for proc in Path('/proc').glob('[0-9]*'):
        try:
            with (proc / 'maps').open(errors='replace') as maps:
                require(not any(busy(line.split(None, 5)[-1].strip()) for line in maps),
                        'mapped backup')
            for fd in [proc / 'cwd', proc / 'exe', proc / 'root', *(proc / 'fd').iterdir()]:
                try:
                    require(not busy(os.readlink(fd)), 'open backup')
                except FileNotFoundError:
                    continue
        except (ProcessLookupError, FileNotFoundError):
            continue


def tar(root, names):
    return ['tar', '-C', root, '--sort=name', '--numeric-owner', '--one-file-system',
            '--format=posix', '--pax-option=delete=atime,delete=ctime,exthdr.name=%d/PaxHeaders/%f',
            '--acls', '--xattrs', '-cf', '-', '--', *names]



def snapshot(d):
    f = d / 'files.restic'
    if not f.exists():
        return None
    require(0 < f.lstat().st_size <= 160, 'invalid snapshot reference')
    match = re.fullmatch(r'([a-f0-9]{64}) ([1-9][0-9]{0,12}) ([a-f0-9]{64})\n', f.read_text('ascii'))
    require(match and int(match[2]) % 512 == 0, 'invalid snapshot identity or size')
    return match[1], int(match[2]), match[3]


def restic(*args):
    repo = ROOT / DAILY.parent / 'files-restic'
    safe(repo, True, ROOT.stat().st_dev)
    safe(CREDENTIALS, True, CREDENTIALS.stat().st_dev)
    for name in ('password', 'repository'):
        safe(CREDENTIALS / name, False, CREDENTIALS.stat().st_dev)
    cmd = ['env', '-i', 'PATH=/usr/bin:/bin', 'GOMAXPROCS=1', 'GOMEMLIMIT=190MiB',
           '/usr/bin/restic', '--no-cache', '-r', str(repo), '-p', str(CREDENTIALS / 'password')]
    expected = (CREDENTIALS / 'repository').read_text('ascii').strip()
    require(re.fullmatch('[a-f0-9]{64}', expected) and
            json.loads(sp.check_output([*cmd, 'cat', 'config'], timeout=60))['id'] == expected,
            'unexpected file repository')
    return [*cmd, *args]


class Digest:
    def __init__(self, src=None):
        self.src, self.sha = src, hashlib.sha256()

    def read(self, n):
        block = self.src.read(n)
        self.sha.update(block)
        return block

    def write(self, data):
        self.sha.update(data)
        return len(data)


def restore_files(d, archive=None):
    ref, size, expected = snapshot(d)
    with sp.Popen(restic('dump', ref, 'files.tar'), stdout=sp.PIPE) as stream:
        data = Digest(stream.stdout)
        if archive is None:
            # Previously retained snapshots must still be readable before rotation.
            total = 0
            while block := data.read(1 << 20):
                total += len(block)
            require(total == size, 'incomplete file snapshot')
        else:
            info = tarfile.TarInfo(str(DAILY / d.name / 'files.tar'))
            info.size, info.mode, info.mtime = size, 0o600, int(d.stat().st_mtime)
            archive.addfile(info, data)
            require(not data.read(1), 'snapshot size changed')
        require(stream.wait(timeout=120) == 0 and data.sha.hexdigest() == expected,
                'restored snapshot checksum mismatch')


def pack(root, paths, sink):
    # Keep the original GNU tar stream for existing receipts. A mixed pack also
    # carries an independent uncompressed files.tar. Borg deduplicates that stream.
    if not any((d / 'files.restic').exists() for d in paths):
        with sp.Popen(tar(root, [p.relative_to(root) for p in paths]), stdout=sp.PIPE) as stream:
            shutil.copyfileobj(stream.stdout, sink, 1 << 20)
            require(stream.wait() == 0, 'backup export failed')
        return
    with tarfile.open(fileobj=sink, mode='w|', format=tarfile.PAX_FORMAT,
                      bufsize=256*1024, copybufsize=256*1024) as archive:
        for d in paths:
            archive.add(d, arcname=str(d.relative_to(root)), recursive=False)
            for f in sorted(d.iterdir()):
                archive.add(f, arcname=str(f.relative_to(root)), recursive=False)
            if snapshot(d):
                restore_files(d, archive)


def ensure_distinct(groups):
    refs = {}
    for d, _ in groups:
        if point := snapshot(d):
            require(point[0] not in refs, 'shared snapshot reference')
            refs[point[0]] = d
    if refs:
        entries = json.loads(sp.check_output(restic('snapshots','--json'), timeout=120))
        tags = {s['id']: s.get('tags') for s in entries}
        for ref, d in refs.items():
            require(tags.get(ref) == ['daily-' + d.name], 'missing or mismatched snapshot')


def retire(root, paths, before, digest):
    # Only root-owned flat directories. Move under the same filesystem and re-read
    # every byte while rollback is still possible. Never recursively delete a tree.
    require(stamps(root, paths) == before, 'backup changed')
    quiet(paths)
    stage = Path(tempfile.mkdtemp(dir=root, prefix='.miro-retiring-'))
    moved = []
    try:
        for p in paths:
            to = stage / p.relative_to(root)
            to.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            p.rename(to)
            moved.append(to)
        staged = stamps(stage, moved)
        # Renaming changes the directory ctime, but not file metadata.
        for d in moved:
            k = str(d.relative_to(stage))
            require(staged[k][:3] == before[k][:3], 'directory replaced')
        require(staged.keys() == before.keys() and all(
            staged[k] == before[k] for k in staged if stat.S_ISREG(staged[k][-1])),
            'changed during move')
        restored = Digest()
        pack(stage, moved, restored)
        require(restored.sha.hexdigest() == digest, 'restored bytes do not match')
        quiet(moved)
        require(stamps(stage, moved) == staged, 'changed during verification')
    except BaseException:
        for p in reversed(moved):
            dest = root / p.relative_to(stage)
            if not os.path.lexists(dest):
                p.rename(dest)
        raise
    else:
        for p in moved:
            for f in p.iterdir():
                s = f.lstat()
                require((s.st_ino, s.st_size, s.st_mtime_ns, s.st_ctime_ns, s.st_mode)
                        == staged[str(f.relative_to(stage))], 'unexpected file')
                f.unlink()
            p.rmdir()
    finally:
        for d in (stage / DAILY, stage / DAILY.parent, stage):
            if d.is_dir() and not any(d.iterdir()):
                d.rmdir()


def report(root, groups):
    paths = [p for p, pull in groups if pull]
    before = stamps(root, paths)
    all_files = stamps(root, [d for d, _ in groups])
    # Time alone can make more directories eligible during an interrupted
    # transfer. Bind the receipt to both the protected metadata and tar order.
    selected = [str(p.relative_to(root)) for p in paths]
    revision = json.dumps([all_files, selected], sort_keys=True).encode()
    extra = {str(d.relative_to(root) / 'files.tar'): ref[1] for d in paths if (ref := snapshot(d))}
    plan = dict(key=hashlib.sha256(revision).hexdigest(),
                files=[*before, *extra], size=sum(s[1] for s in before.values()) + sum(extra.values()),
                daily=sum(p.parent == root / DAILY for p in paths), count=len(paths),
                kept=Counter('daily' if p.parent == root / DAILY else 'release'
                             for p, pull in groups if not pull),
                free=shutil.disk_usage(root).free)
    return paths, before, plan


@contextmanager
def locked(path, create=False):
    flags = os.O_NOFOLLOW | os.O_NONBLOCK | os.O_RDONLY
    fd = os.open(path, flags | (os.O_CREAT if create else os.O_DIRECTORY), 0o600)
    try:
        s = os.fstat(fd)
        require(s.st_uid == os.geteuid() and not s.st_mode & 0o022 and
                (not create or stat.S_ISREG(s.st_mode) and s.st_nlink == 1), 'unsafe lock')
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield
    finally:
        os.close(fd)


def run(action, key='', digest=''):
    require(os.geteuid() == 0 and ROOT.resolve() == ROOT, 'unexpected remote root')
    require(sp.check_output(['systemctl', 'show', '-p', 'ActiveState', '--value', 'miropencart-backup.service'],
                            text=True).strip() == 'inactive', 'daily backup in progress')
    groups = select(ROOT, time.time())
    paths, before, plan = report(ROOT, groups)
    if action == 'plan':
        print(json.dumps(plan))
        return
    require(paths and plan['key'] == key, 'selection changed')
    if action == 'pack':
        with locked(ROOT / DAILY):
            require(select(ROOT, time.time()) == groups, 'backup rotation in progress')
            quiet(paths)
            ensure_distinct(groups)
            for d, selected in groups:
                validated(d)
                if not selected and snapshot(d):
                    restore_files(d)
            require(report(ROOT, groups)[2]['key'] == key, 'changed during validation')
            pack(ROOT, paths, sys.stdout.buffer)
    elif action == 'retire':
        require(re.fullmatch('[a-f0-9]{64}', digest), 'missing restore digest')
        with locked(ROOT / DAILY), locked('/run/lock/miro-switch.lock', create=True):
            require(select(ROOT, time.time()) == groups and report(ROOT, groups)[2]['key'] == key,
                    'backup rotation in progress')
            ensure_distinct(groups)
            retired_ids = [ref[0] for d in paths if (ref := snapshot(d))]
            if retired_ids:
                # The local repository belongs solely to this job and the daily
                # timer. Both application locks are held. Never remove live locks.
                sp.run(restic('unlock', '--quiet'), check=True, stdout=sp.DEVNULL, timeout=120)
                sp.run(restic('forget', '--dry-run', '--quiet', *retired_ids),
                       check=True, stdout=sp.DEVNULL, timeout=120)
            retire(ROOT, paths, before, digest)
            # Forget only IDs just restored twice, never latest, tags or age ranges.
            # A failure here leaves redundant chunks. The next daily check prunes
            # unreferenced data only after validating the repository.
            if retired_ids:
                sp.run(restic('forget', '--quiet', *retired_ids), check=True, stdout=sp.DEVNULL, timeout=300)
        print(json.dumps(dict(retired=len(paths), free=shutil.disk_usage(ROOT).free)))
    else:
        raise ValueError('unknown action')


if __name__ == '__main__':
    os.umask(0o077)
    run(*sys.argv[1:])
