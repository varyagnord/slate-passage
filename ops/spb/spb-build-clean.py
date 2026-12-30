"""SPB: expire known disposable build layouts only. Preview unless --apply."""
import argparse
import os
from pathlib import Path
import pwd
import re
import stat
import time

AGE = 7 * 86400
ROOTS = {
    '/tmp': {
        'bundle': r'strizh-gateway\.[0-9a-f]{64}\.tar\.zst',
        'stage': r'strizh-gateway-stage\.[0-9a-f]{64}',
        'store': r'miropencart-storefront\.[a-zA-Z0-9]{8}',
        'fd': r'fd-(?:automation(?:-final)?-image|continuation-image|autonomy-fixes-[0-9]{8})',
    },
    '/var/tmp': {'upload': r'strizh-ha-upload\.[0-9a-f]{32}'},
}
PAYLOAD = {'MANIFEST.sha256', 'payload/strizh_gateway', 'payload/social_login.ocmod.zip'}
FD = {'Containerfile.core', 'Containerfile.browser', 'faucetdesk'}


def layout(kind, files, dirs):
    if kind == 'bundle':
        return files == {''}
    if kind == 'fd':
        return files == FD and dirs == {''}
    if kind == 'stage':
        return files == PAYLOAD and dirs == {'', 'payload'}
    if kind == 'upload':
        allowed = {'bundle.tar.zst'} | {'stage/' + f for f in PAYLOAD}
        return files <= allowed and dirs <= {'', 'stage', 'stage/payload'}
    return (kind == 'store' and 'miropencart-app' in files and
            all(f in {'miropencart-app', 'app.log', 'static/.asset-manifest.json'}
                or re.fullmatch(r'static/(?:[\w.-]+/)*[\w.-]+\.(?:js|css|svg|avif)(?:\.(?:gz|br|zst))?', f)
                for f in files) and
            all(d in {'', 'storage', 'storage/public', 'release', 'static'} or d.startswith('static/')
                for d in dirs))


def inspect(path, kind, cutoff):
    root = path.lstat()
    owners = {0}
    if kind == 'fd':
        owners.add(pwd.getpwnam('faucetdesk-stack').pw_uid)
    if root.st_uid not in owners or root.st_dev != path.parent.stat().st_dev:
        return None
    files, dirs, entries = set(), set(), {}
    pending = [(path, '')]
    while pending:
        p, name = pending.pop()
        s = p.lstat()
        if (max(s.st_mtime, s.st_ctime) > cutoff or s.st_dev != root.st_dev or
                s.st_uid not in (owners | ({1000} if kind == 'store' else set())) or
                s.st_mode & 0o022 or len(entries) >= 3000 or name.count('/') > 7):
            return None
        if stat.S_ISDIR(s.st_mode):
            dirs.add(name)
            for child in p.iterdir():
                pending.append((child, str(child.relative_to(path))))
                if len(pending) > 3000:
                    return None
        elif stat.S_ISREG(s.st_mode) and s.st_nlink == 1:
            if name == 'app.log' and s.st_size:
                return None
            files.add(name)
        else:
            return None
        entries[name] = (s.st_dev, s.st_ino, s.st_ctime_ns, s.st_blocks)
    if layout(kind, files, dirs):
        return entries


def in_use(path):
    target = str(path)
    def match(value):
        return value == target or value.startswith(target + '/')
    with open('/proc/self/mountinfo') as mounts:
        if any(match(f) for line in mounts for f in line.split()[3:5]):
            return True
    for proc in Path('/proc').glob('[0-9]*'):
        try:
            if target in (proc/'maps').read_text(errors='replace'):
                return True
            for f in [proc/'cwd', proc/'exe', proc/'root', *(proc/'fd').iterdir()]:
                try:
                    if match(os.readlink(f)):
                        return True
                except FileNotFoundError:
                    pass
        except (ProcessLookupError, FileNotFoundError):
            continue
    return False


def remove(parent, name, records, rel=''):
    # Pin every parent and never traverse a symlink. Unexpected entries survive.
    s = os.stat(name, dir_fd=parent, follow_symlinks=False)
    if (s.st_dev, s.st_ino, s.st_ctime_ns) != records[rel][:3]:
        raise RuntimeError('changed during cleanup')
    if stat.S_ISREG(s.st_mode):
        os.unlink(name, dir_fd=parent)
        return
    fd = os.open(name, os.O_DIRECTORY | os.O_NOFOLLOW | os.O_RDONLY, dir_fd=parent)
    try:
        opened = os.fstat(fd)
        if (opened.st_dev, opened.st_ino) != records[rel][:2]:
            raise RuntimeError('directory replaced')
        for child in os.listdir(fd):
            remove(fd, child, records, rel + '/' + child if rel else child)
    finally:
        os.close(fd)
    os.rmdir(name, dir_fd=parent)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--apply', action='store_true')
    args = parser.parse_args()
    cutoff = time.time() - AGE
    for root, rules in ROOTS.items():
        for path in sorted(Path(root).iterdir()):
            kind = next((k for k, pat in rules.items() if re.fullmatch(pat, path.name)), None)
            if not kind:
                continue
            if kind in {'stage', 'bundle', 'upload'} and not all(
                    f.is_file() and f.stat().st_size for f in (
                        Path('/opt/strizh/strizh_gateway.bak'),
                        Path('/opt/strizh/downloads/social_login.ocmod.zip.bak'))):
                print('keep (missing rollback)', path)
                continue
            records = inspect(path, kind, cutoff)
            if not records or in_use(path) or records != inspect(path, kind, cutoff):
                print('keep', path)
                continue
            if args.apply:
                fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
                try:
                    remove(fd, path.name, records)
                finally:
                    os.close(fd)
            print('removed' if args.apply else 'candidate', sum(v[3] for v in records.values()) * 512, path)


if __name__ == '__main__':
    main()
