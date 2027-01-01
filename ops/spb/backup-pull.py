#!/usr/bin/env python3
"""Pull verified SPB backups into a private encrypted Borg 1.x repository."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import shutil
import stat
import subprocess as sp
import tarfile
import tempfile

CONF = Path.home() / '.config/miro-spb-archive'
REPO = Path.home() / 'server-backups/spb/miro-borg'
SOURCE = Path(__file__).with_name('backup-source.py')
SSH = ['/usr/bin/ssh', '-T', '-oBatchMode=yes', '-oStrictHostKeyChecking=yes',
       '-oConnectTimeout=12', '-oServerAliveInterval=20', '-oServerAliveCountMax=3', 'spb']


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def private(path, directory=False):
    s = path.lstat()
    require(path.resolve() == path and s.st_uid == os.geteuid() and not s.st_mode & 0o077
            and (stat.S_ISDIR(s.st_mode) if directory else
                 stat.S_ISREG(s.st_mode) and s.st_nlink == 1), 'unsafe local path or permissions')


def borg(*args):
    env = {k: v for k, v in os.environ.items() if not k.startswith('BORG_')}
    env['BORG_PASSCOMMAND'] = shlex.join(['/usr/bin/cat', str(CONF / 'passphrase')])
    return ['/usr/bin/borg', *map(str, args)], env


def call(*args):
    cmd, env = borg(*args)
    return sp.check_output(cmd, env=env, stdin=sp.DEVNULL)


def repo_id():
    private(CONF, True)
    private(CONF / 'passphrase')
    private(REPO, True)
    repo = json.loads(call('info', '--json', REPO))
    require(repo['encryption']['mode'] == 'repokey-blake2', 'unexpected repository encryption')
    return repo['repository']['id']


def create_private(path, value):
    with open(path, 'x', opener=lambda name, flags: os.open(name, flags, 0o600)) as out:
        out.write(value)
        out.flush()
        os.fsync(out.fileno())


def initialize():
    require(not os.path.lexists(REPO) and not os.path.lexists(CONF), 'already configured')
    # Bind this installation to the same SSH endpoint as the deployment client.
    machine = sp.check_output(SSH + ['sha256sum /etc/machine-id']).decode().split()[0]
    require(re.fullmatch('[a-f0-9]{64}', machine), 'invalid server identity')
    CONF.mkdir(mode=0o700, parents=True)
    create_private(CONF / 'machine', machine)
    create_private(CONF / 'passphrase', secrets.token_urlsafe(48) + '\n')
    REPO.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    call('init', '--encryption=repokey-blake2', '--append-only', REPO)
    create_private(CONF / 'repository', repo_id())
    call('key', 'export', REPO, CONF / 'key.export')
    (CONF / 'key.export').chmod(0o600)
    print('Initialized encrypted repository. Preserve its configuration separately.')


def remote(*args):
    private(CONF, True)
    private(CONF / 'machine')
    machine = (CONF / 'machine').read_text()
    require(re.fullmatch('[a-f0-9]{64}', machine), 'invalid server identity')
    check = ("import hashlib,sys\n"
             f"if hashlib.sha256(open('/etc/machine-id','rb').read()).hexdigest() != '{machine}':"
             " sys.exit('wrong host')\n")
    return SSH + [shlex.join(['ionice', '-c3', 'nice', '-n', '15', 'python3', '-I', '-c',
                              check + SOURCE.read_text(), *args])]


class CheckedStream:
    def __init__(self, src):
        self.src = src
        self.sha = hashlib.sha256()

    def read(self, n):
        block = self.src.read(n)
        self.sha.update(block)
        return block


def restore_check(archive, files):
    cmd, env = borg('extract', '--stdout', archive, 'backups.tar')
    with sp.Popen(cmd, stdin=sp.DEVNULL, stdout=sp.PIPE, env=env) as read:
        data = CheckedStream(read.stdout)
        with tarfile.open(fileobj=data, mode='r|') as restored:
            names = []
            for item in restored:
                require(item.isfile() or item.isdir(), 'unexpected archive member')
                names.append(item.name)
        while data.read(1 << 20):
            pass
        require(read.wait() == 0 and sorted(names) == sorted(files), 'incomplete restore')
        return data.sha.hexdigest()


def verified_repository():
    private(CONF / 'repository')
    require(repo_id() == (CONF / 'repository').read_text(), 'wrong archive repository')


def save_receipt(name, files, digest):
    # No database contents or credentials here, only filenames and archive checksums.
    directory = REPO.parent / 'miro-receipts'
    directory.mkdir(mode=0o700, exist_ok=True)
    private(directory, True)
    record = (json.dumps(dict(files=files, sha256=digest), sort_keys=True) + '\n').encode()
    file = directory / (name + '.json')
    if os.path.lexists(file):
        private(file)
        require(file.read_bytes() == record, 'conflicting local receipt')
        return
    with tempfile.NamedTemporaryFile(dir=directory, delete=False) as out:
        out.write(record)
        out.flush()
        os.fsync(out.fileno())
    os.replace(out.name, file)
    fd = os.open(directory, os.O_DIRECTORY | os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)


def list_sets(verify):
    verified_repository()
    for name in call('list', '--short', REPO).decode().splitlines():
        require(re.fullmatch(r'miro-[a-f0-9]{64}', name), 'unknown archive')
        file = REPO.parent / 'miro-receipts' / (name + '.json')
        private(file)
        record = json.loads(file.read_bytes())
        if verify:
            sha = restore_check(f'{REPO}::{name}', record['files'])
            require(sha == record['sha256'], 'restored digest mismatch')
        print(name, 'verified' if verify else '')
        for path in record['files']:
            if '/' not in path or (path.startswith('miropencart/daily/') and path.count('/') == 2):
                print(' ', path)


def pull(apply=False):
    plan = json.loads(sp.check_output(remote('plan')))
    key, count = plan['key'], plan['count']
    require(re.fullmatch('[a-f0-9]{64}', key), 'invalid selection')
    print(f"SPB free {plan['free'] >> 20} MiB, eligible {count} sets ({plan['size'] >> 20} MiB), "
          f"including {plan['daily']} daily, kept {plan['kept']}", flush=True)
    if not apply or not count:
        return
    verified_repository()
    require(shutil.disk_usage(REPO).free >= (10 << 30) + 2 * plan['size'], 'local disk low')
    name = 'miro-' + key
    archive = f'{REPO}::{name}'
    if name not in call('list', '--short', REPO).decode().splitlines():
        # A failed producer must never commit a partial stdin archive.
        # A restarted tar stream always begins at byte zero. Borg checkpoints
        # would be partial archives with no receipt, blocking later verification.
        call('create', '--checkpoint-interval', '0', '--compression', 'auto,zstd,3', '--stdin-name', 'backups.tar',
             '--content-from-command', archive, '--', *remote('pack', key))
    digest = restore_check(archive, plan['files'])
    save_receipt(name, plan['files'], digest)
    print('Restored', name, 'SHA256', digest, flush=True)
    result = json.loads(sp.check_output(remote('retire', key, digest)))
    require(result['retired'] == count, 'unexpected retirement count')
    print(f"Archived {count} sets. SPB free {result['free'] >> 20} MiB.")


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--init', action='store_true')
    mode.add_argument('--apply', action='store_true')
    mode.add_argument('--list', action='store_true')
    mode.add_argument('--verify', action='store_true')
    mode.add_argument('--stream', metavar='ARCHIVE', help='write one verified tar to a pipe')
    args = parser.parse_args()
    if args.init:
        initialize()
        return
    private(CONF, True)
    with (CONF / 'pull.lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        if args.stream:
            require(re.fullmatch(r'miro-[a-f0-9]{64}', args.stream) and not os.isatty(1),
                    'use an exact archive name and redirect stdout')
            verified_repository()
            file = REPO.parent / 'miro-receipts' / (args.stream + '.json')
            private(file)
            record = json.loads(file.read_bytes())
            archive = f'{REPO}::{args.stream}'
            require(restore_check(archive, record['files']) == record['sha256'], 'digest mismatch')
            cmd, env = borg('extract', '--stdout', archive, 'backups.tar')
            sp.run(cmd, check=True, stdin=sp.DEVNULL, env=env)
        elif args.list or args.verify:
            list_sets(args.verify)
        else:
            pull(args.apply)


if __name__ == '__main__':
    main()
