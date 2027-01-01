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
import tempfile
import time

ROOT = Path('/var/backups')
DAILY = Path('miropencart/daily')
DAILY_FILES = {'postgres.dump', 'files.tar.gz', 'config.tar.gz', 'SHA256SUMS'}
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
            require({f.name for f in p.iterdir()} == allowed, 'unexpected backup contents')
            files = [safe(p / name, False, dev) for name in sorted(allowed)]
            require(all(f.st_size for f in files), 'empty backup')
            newest = max(max(f.st_mtime, f.st_ctime) for f in [s, *files])
            groups.append((p, index >= keep and newest <= now - age))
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
        with sp.Popen(tar(stage, [p.relative_to(stage) for p in moved]), stdout=sp.PIPE) as stream:
            actual = hashlib.file_digest(stream.stdout, 'sha256').hexdigest()
            require(stream.wait() == 0 and actual == digest, 'restored bytes do not match')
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
    plan = dict(key=hashlib.sha256(revision).hexdigest(),
                files=list(before), size=sum(s[1] for s in before.values()),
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
        quiet(paths)
        for d, _ in groups:
            validated(d)
        require(report(ROOT, groups)[2]['key'] == key, 'changed during validation')
        sp.run(tar(ROOT, [p.relative_to(ROOT) for p in paths]), check=True)
    elif action == 'retire':
        require(re.fullmatch('[a-f0-9]{64}', digest), 'missing restore digest')
        with locked(ROOT / DAILY), locked('/run/lock/miro-switch.lock', create=True):
            require(select(ROOT, time.time()) == groups and report(ROOT, groups)[2]['key'] == key,
                    'backup rotation in progress')
            retire(ROOT, paths, before, digest)
        print(json.dumps(dict(retired=len(paths), free=shutil.disk_usage(ROOT).free)))
    else:
        raise ValueError('unknown action')


if __name__ == '__main__':
    os.umask(0o077)
    run(*sys.argv[1:])
