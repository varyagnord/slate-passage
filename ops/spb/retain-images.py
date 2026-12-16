"""Podman host only. Preview by default. Keep active and two rollback images."""
import re
import subprocess
import sys
import time


def podman(*args):
    return subprocess.check_output(["podman", *args], text=True, timeout=60).strip()


def active():
    live = podman("inspect", "miropencart", "--format", "{{.State.Running}} {{.Image}}")
    tag = podman("image", "inspect", "localhost/miropencart:spb", "--format", "{{.Id}}")
    if live != "true " + tag:
        raise RuntimeError("Deployment in progress or app offline")
    return tag


def prune(apply):
    current = active()
    keep = {current}
    rows = []
    for line in podman("images", "--format", "{{.Repository}}:{{.Tag}}").splitlines():
        match = re.fullmatch(r"(?:docker\.io/library/miropencart:order|localhost/miropencart:before-order)([0-9]+)", line)
        if not match:
            continue
        key = podman("image", "inspect", line, "--format", "{{.Id}}")
        if not re.fullmatch("[0-9a-f]{64}", key):
            raise RuntimeError("Unexpected image ID")
        rows.append((int(match[1]), line, key))
    for _, name, key in sorted(rows, reverse=True):
        if name.startswith("localhost/") and len(keep) < 3:
            keep.add(key)
    if len(keep) < 3:
        return
    for _, name, key in rows:
        if key in keep:
            continue
        created = podman("image", "inspect", key, "--format", "{{.Created}}")
        stamp = int(subprocess.check_output(["date", "-d", " ".join(created.split()[:3]), "+%s"]))
        if time.time() - stamp < 172800:
            continue
        print(name)
        if apply and active() == current and podman("image", "inspect", name, "--format", "{{.Id}}") == key:
            podman("rmi", name)


if __name__ == "__main__":
    prune(sys.argv[1:] == ["--apply"])
