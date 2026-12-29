"""SPB only. Preview by default. Only drop older, unused builds confirmed archived by the release workstation."""
import argparse
import fcntl
import json
import re
import subprocess
from pathlib import Path

LIVE = 'localhost/miropencart:spb'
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


def candidates(rows, current, verified):
    images = {r['Id']: r for r in rows if r.get('Names') and
              all(MANAGED.fullmatch(n) for n in r['Names'])}
    if current not in images or not all(re.fullmatch('[a-f0-9]{64}', k) for k in images):
        raise RuntimeError('Unexpected active tag or image ID')
    previous = sorted((r['Created'], k) for k, r in images.items()
                      if k != current and r['Created'] < images[current]['Created'])
    for _, key in previous:
        if key in verified and not images[key]['Containers']:
            yield key, sorted(images[key]['Names'])


def snapshot():
    return json.loads(podman('images', '--no-trunc', '--format', 'json'))


def prune(apply, archived):
    current = active()
    record = Path('/var/lib/miro-archived-images.json')
    if archived:
        if archived[0] != current or not all(re.fullmatch('[a-f0-9]{64}', i) for i in archived):
            raise RuntimeError('Unexpected release')
        if apply:
            tmp = record.with_suffix('.tmp')
            tmp.write_text(json.dumps(archived))
            tmp.replace(record)
    elif record.exists():
        archived = json.loads(record.read_text())
    if not archived or archived[0] != current:
        return
    subprocess.run(['curl', '-fsS', '--max-time', '5', 'http://127.0.0.1:18087/readyz'],
                   stdout=subprocess.DEVNULL, check=True)
    for key, names in candidates(snapshot(), current, set(archived[1:])):
        print(key[:12], *names, flush=True)
        if not apply:
            continue
        if active() != current or not any(r['Id'] == key and not r['Containers']
                                         and sorted(r['Names'] or []) == names for r in snapshot()):
            raise RuntimeError('Concurrent image change')
        for name in names:
            if podman('image', 'inspect', name, '--format', '{{.Id}}') != key:
                raise RuntimeError('Tag changed')
            podman('rmi', '--no-prune', name)  # never force removal of a referenced image


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--apply', action='store_true')
    parser.add_argument('--archived', nargs='+')
    args = parser.parse_args()
    with open('/run/miro-retain.lock', 'a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        prune(args.apply, args.archived)
