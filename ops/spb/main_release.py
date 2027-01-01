#!/usr/bin/env python3
"""Build a production image from the exact published Git tree, never the worktree."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tarfile
import tempfile

ROOT = Path(__file__).resolve().parents[2]
LABEL = 'org.opencontainers.image.revision'
ORIGINS = {prefix + 'varyagnord/slate-passage' + suffix
           for prefix in ('https://github.com/', 'git@github.com:', 'ssh://git@github.com/')
           for suffix in ('', '.git')}


def require(ok, message):
    if not ok:
        raise ValueError(message)


def git(*args):
    return sp.check_output(['git', '--no-replace-objects', *args], cwd=ROOT, timeout=90)


def clean_main(expected=None):
    require(git('symbolic-ref', '--short', 'HEAD').strip() == b'main', 'requires main')
    require(git('remote', 'get-url', 'origin').decode().strip() in ORIGINS, 'unexpected origin')
    head = git('rev-parse', '--verify', 'HEAD').decode().strip()
    require(expected is None or head == expected, 'HEAD changed during release')
    require(git('rev-parse', 'refs/remotes/origin/main').decode().strip() == head,
            'local origin/main differs, fetch or push first')
    require(not git('status', '--porcelain=v1', '-z', '--untracked-files=all',
                    '--ignore-submodules=none'), 'index or worktree is dirty')
    require(all(line.startswith(b'H ') for line in git('ls-files', '-vz').split(b'\0') if line),
            'hidden index entries (skip-worktree or assume-unchanged)')
    require(git('ls-remote', '--exit-code', '--refs', 'origin', 'refs/heads/main').split()
            == [head.encode(), b'refs/heads/main'], 'GitHub main differs')
    return head


def snapshot(head, folder):
    # Check every blob too: archive attributes must not drop or rewrite a file.
    archive = folder / 'source.tar'
    tree = folder / 'source'
    tree.mkdir()
    git('archive', '--format=tar', '--output=' + str(archive), head)
    with tarfile.open(archive, 'r:') as src:
        require(all(m.isfile() or m.isdir() for m in src), 'unexpected archive entry')
        src.extractall(tree, filter='data')
    # The data filter leaves directory permissions to umask. Docker preserves
    # those modes, so 0077 would make the copied static assets root-only.
    # Only normalise the Git tree inside the private temporary directory.
    files = set()
    for entry in tree.rglob('*'):
        if entry.is_dir():
            entry.chmod(0o755)
        else:
            files.add(entry.relative_to(tree).as_posix())
    for row in git('ls-tree', '-rz', head).split(b'\0'):
        if not row:
            continue
        meta, name = row.decode().split('\t', 1)
        mode, kind, oid = meta.split()
        require(kind == 'blob' and mode in ('100644', '100755') and name in files,
                f'missing or unsupported release file: {name}')
        p = tree / name
        data = p.read_bytes()
        blob = hashlib.sha1(f'blob {len(data)}\0'.encode() + data, usedforsecurity=False)
        require(blob.hexdigest() == oid, f'Git archive content differs: {name}')
        p.chmod(int(mode[-3:], 8))
        files.remove(name)
    require(not files, 'unexpected files in release archive')
    return tree


def migrations(folder):
    result = {}
    for sql in sorted(folder.glob('*.sql')):
        number = int(sql.name.split('_', 1)[0])
        require(number not in result, f'duplicate SQLx version {number}')
        result[number] = hashlib.sha384(sql.read_bytes()).hexdigest()
    require(result, 'no migrations found')
    return result


def compare_migrations(local, rows, *, live=False):
    applied = set()
    for line in rows.splitlines():
        version, success, checksum = line.split('|')
        number = int(version)
        require(success == 't' and number not in applied, f'invalid SQLx state: {number}')
        require(number in local, f'missing migration: {number}')
        require(local[number] == checksum, f'changed migration: {number}')
        applied.add(number)
    require(applied, 'empty production migration history')
    pending = sorted(local.keys() - applied)
    require(not pending or pending[0] > max(applied), 'out-of-order migration')
    require(not live or not pending, 'unapplied SQLx migrations after switch')
    print(f'SQLx: {len(applied)} verified, pending {pending}', file=sys.stderr)


def check_database(local, *, live=False):
    # A single read-only SELECT. Do not copy data or credentials to the builder.
    command = ('podman exec -i miropencart-db psql -XqAt -v ON_ERROR_STOP=1 '
               '-U miropencart -d miropencart')
    sql = "BEGIN READ ONLY; SELECT version,success,encode(checksum,'hex') FROM _sqlx_migrations ORDER BY version; COMMIT;"
    rows = sp.check_output(['ssh', '-T', '-oBatchMode=yes', 'spb', command],
                           input=sql, text=True, timeout=60)
    compare_migrations(local, rows, live=live)


def docker_id(image):
    require(re.fullmatch(r'[a-z0-9][a-z0-9._:/-]*', image), 'invalid local image')
    return sp.check_output(['docker','image','inspect','--format','{{.Id}}',image],
                           text=True).strip()


def build(requested=None):
    head = clean_main()
    cache = Path(os.environ.get('XDG_CACHE_HOME', Path.home()/'.cache')) / 'miro-image'
    cache.mkdir(parents=True, exist_ok=True, mode=0o700)
    with tempfile.TemporaryDirectory(dir=cache) as tmp:
        folder = Path(tmp)
        source = snapshot(head, folder)
        history = migrations(source / 'migrations')
        check_database(history)
        iid = folder / 'image-id'
        sp.run(['docker','build','--progress=plain','--iidfile',str(iid),
                '--label',f'{LABEL}={head}', '.'], cwd=source, stdout=sys.stderr, check=True)
        result = iid.read_text().strip()
        require(re.fullmatch(r'sha256:[a-f0-9]{64}', result), 'bad image id')
        if requested is not None:
            require(result == docker_id(requested), 'image differs from the clean Git build')
        # Inspect as the image's runtime user. An inaccessible subtree must
        # fail the build, even if hashed copies of its assets are readable.
        blocked = sp.check_output([
            'docker', 'run', '--rm', '--network=none', '--read-only', '--entrypoint',
            'find', result, '/app/static', '(', '!', '-readable', '-o', '(', '-type',
            'd', '!', '-executable', ')', ')', '-print', '-quit'])
        require(not blocked, 'runtime cannot read static assets')
        clean_main(head)
        check_database(history)
        if requested is None:
            sp.run(['docker','tag',result,'miropencart:main-'+head[:12]],check=True)
        print(f'main {head} -> {result}',file=sys.stderr)
        return head, result


def verify_live(image):
    head = clean_main()
    local = docker_id(image)
    require(re.fullmatch(r'sha256:[a-f0-9]{64}',local),'invalid Docker id')
    labels = json.loads(sp.check_output(['docker','image','inspect','--format',
                                         '{{json .Config.Labels}}',local]))
    require((labels or {}).get(LABEL) == head, 'missing or incorrect revision')
    command = """set -eu
for name in miropencart miropencart-monitor; do
    podman inspect -f '{{.State.Running}} {{.Image}}' "$name"
done
podman image inspect -f '{{.Id}}' localhost/miropencart:spb"""
    live = sp.check_output(['ssh','-T','-oBatchMode=yes','spb',command],text=True,timeout=60)
    expected = local[7:]
    require(live.splitlines() == ['true '+expected]*2+[expected], 'running image mismatch')
    with tempfile.TemporaryDirectory() as tmp:
        sql = migrations(snapshot(head, Path(tmp)) / 'migrations')
        check_database(sql, live=True)
    print(f'Verified SPB: {head} {local}')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest='command',required=True)
    sub.add_parser('build')
    sub.add_parser('verify-live').add_argument('image')
    try:
        args = parser.parse_args()
        if args.command == 'build':
            print(build()[1])
        else:
            verify_live(args.image)
    except (ValueError, sp.SubprocessError, OSError) as exc:
        sys.exit(f'Release stopped: {exc}')
