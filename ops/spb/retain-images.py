"""SPB only. Preview by default. Only drop superseded, unused builds confirmed archived by the release workstation."""
import argparse
import fcntl
import json
import re
import subprocess
from pathlib import Path

LIVE = 'localhost/miropencart:spb'
RECORD = Path('/var/lib/miro-archived-images.json')
IMAGE = re.compile('[a-f0-9]{64}')
# Other repositories and unrecognised aliases (including manual pin-*) protect the whole ID.
MANAGED = re.compile(
    r'(?:localhost/miropencart:(?:spb|pin-before-[0-9a-f]{12}|before-[a-zA-Z0-9._-]+|stage-[0-9a-f]{16}|still23|prefee26|prelab26)'
    r'|docker\.io/library/miropencart:(?:order[0-9]+|final24|safe24|fallback24|nav23|dec23d|desk22-final|ready22|grow22|fast20|proof20|zenpatch20|presslive19|help19|desk-tips-final|desk19))'
)


def podman(*args):
    return subprocess.check_output(['podman', *args], text=True, timeout=90).strip()


def active():
    tag = podman('image', 'inspect', LIVE, '--format', '{{.Id}}')
    for name in ('miropencart', 'miropencart-monitor'):
        if podman('inspect', name, '--format', '{{.State.Running}} {{.Image}}') != 'true ' + tag:
            raise RuntimeError('Deployment in progress or service offline')
    return tag


def candidates(rows, current, verified, *, include_busy=False):
    # Podman may report a row per tag. Never discard contrary evidence for one ID.
    images = {}
    for row in rows:
        key = row['Id']
        names = tuple(sorted(row['Names'] or ()))
        state = (row['Created'], row['Containers'], names)
        if images.setdefault(key, state) != state:
            raise RuntimeError('Conflicting Podman rows')
    if current not in images or not IMAGE.fullmatch(current) or LIVE not in images[current][2]:
        raise RuntimeError('Unexpected active tag or image ID')
    latest = images[current][0]
    if type(latest) is not int:
        raise RuntimeError('Unexpected creation time')
    previous = []
    for key, (created, containers, names) in images.items():
        if not names or not all(MANAGED.fullmatch(n) for n in names):
            if key == current:
                raise RuntimeError('Unexpected active alias')
            continue
        if not IMAGE.fullmatch(key) or type(created) is not int or type(containers) is not int:
            raise RuntimeError('Unexpected image metadata')
        if key == current or key not in verified or created > latest:
            continue
        if containers and not include_busy:
            continue
        if LIVE in names or len(set(names)) != len(names):
            raise RuntimeError('Conflicting image aliases')
        # Created is a build timestamp, not deployment order. With a tie only the
        # exact tag left by the switch proves retirement. Keep bare staging tags.
        marker = 'localhost/miropencart:before-' + key[:16]
        stage = 'localhost/miropencart:stage-' + key[:16]
        if created == latest and (marker not in names or not set(names) <= {marker, stage}):
            continue
        # Preserve evidence across interrupted untagging, including timer retries.
        previous.append((created, key, sorted(names, key=lambda n: n == marker)))
    for _, key, names in sorted(previous):
        yield key, names


def snapshot():
    return json.loads(podman('images', '--no-trunc', '--format', 'json'))


def ready(current):
    if active() != current:
        raise RuntimeError('Active image changed')
    subprocess.run(['curl', '-fsS', '--max-time', '5', 'http://127.0.0.1:18087/readyz'],
                   stdout=subprocess.DEVNULL, check=True)


def remember(current, pending):
    record = json.dumps([current, *sorted(pending)])
    if not RECORD.exists() or RECORD.read_text() != record:
        tmp = RECORD.with_suffix('.tmp')
        tmp.write_text(record)
        tmp.replace(RECORD)


def prune(apply, archived):
    current = active()
    supplied = archived is not None
    if not supplied:
        if not RECORD.exists():
            return
        archived = json.loads(RECORD.read_text())
    if not isinstance(archived, list) or not archived or not all(
            isinstance(i, str) and IMAGE.fullmatch(i) for i in archived):
        raise RuntimeError('Invalid archive record')
    if archived[0] != current:
        if supplied:
            raise RuntimeError('Unexpected release')
        return
    verified = set(archived[1:])
    ready(current)
    rows = snapshot()
    plan = list(candidates(rows, current, verified))
    pending = set(dict(candidates(rows, current, verified, include_busy=True)))
    if apply:
        # Keep busy retired builds for retry, never pre-authorize a pending release.
        remember(current, pending)
    for key, names in plan:
        print(key[:12], *names, flush=True)
        if not apply:
            continue
        for index, name in enumerate(names):
            ready(current)
            fresh = dict(candidates(snapshot(), current, verified))
            if fresh.get(key) != names[index:]:
                raise RuntimeError('Concurrent image change')
            if podman('image', 'inspect', name, '--format', '{{.Id}}') != key:
                raise RuntimeError('Tag changed')
            podman('rmi', '--no-prune', name)
        if any(row['Id'] == key for row in snapshot()):
            raise RuntimeError('Incomplete removal')
        pending.remove(key)
        remember(current, pending)
    if apply and plan:
        ready(current)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--apply', action='store_true')
    parser.add_argument('--archived', nargs='+')
    args = parser.parse_args()
    with open('/run/lock/miro-switch.lock', 'a') as switch, open('/run/miro-retain.lock', 'a') as lock:
        fcntl.flock(switch, fcntl.LOCK_EX | fcntl.LOCK_NB)
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        prune(args.apply, args.archived)
