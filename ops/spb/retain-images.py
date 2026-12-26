"""SPB only. Preview by default. Keep active, five previous builds and recent stages."""
import argparse
import fcntl
import json
import re
import subprocess
import time

LIVE = 'localhost/miropencart:spb'
# Other repositories and unrecognised aliases (including pin-*) protect the whole ID.
MANAGED = re.compile(
    r'(?:localhost/miropencart:(?:spb|before-[a-zA-Z0-9._-]+|stage-[0-9a-f]{16}|still23|prefee26|prelab26)'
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


def candidates(rows, current, now, grace=48*3600):
    images = {r['Id']: r for r in rows if r.get('Names') and
              all(MANAGED.fullmatch(n) for n in r['Names'])}
    if current not in images or not all(re.fullmatch('[a-f0-9]{64}', k) for k in images):
        raise RuntimeError('Unexpected active tag or image ID')
    cutoff = min(now - grace, images[current]['Created'])
    # Do not count unactivated, newer staging builds as rollback versions.
    previous = sorted((r['Created'], k) for k, r in images.items()
                      if k != current and r['Created'] < images[current]['Created'])
    for created, key in previous[:-5]:
        if created < cutoff and not images[key]['Containers']:
            yield key, sorted(images[key]['Names'])


def snapshot():
    return json.loads(podman('images', '--no-trunc', '--format', 'json'))


def prune(apply):
    current = active()
    for key, names in candidates(snapshot(), current, time.time()):
        print(key[:12], *names, flush=True)
        if not apply:
            continue
        if active() != current or not any(r['Id'] == key and not r['Containers']
                                         and sorted(r['Names'] or []) == names for r in snapshot()):
            raise RuntimeError('Concurrent image change')
        for name in names:
            if podman('image', 'inspect', name, '--format', '{{.Id}}') != key:
                raise RuntimeError('Tag changed')
            podman('rmi', name)  # never force removal of a referenced image


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--apply', action='store_true')
    args = parser.parse_args()
    with open('/run/miro-retain.lock', 'a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        prune(args.apply)
