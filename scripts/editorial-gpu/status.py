"""Read-only progress and capacity report. Does not initialise CUDA or download files."""
from pathlib import Path
import hashlib
import json
import shutil
import time


def size(path):
    try:
        return path.stat().st_size
    except FileNotFoundError:
        return 0


def status(home):
    root, config = home / "models", home / "bin"
    models = []
    remaining = 0
    for job in json.loads((config / "models.lock.json").read_text()):
        folder = root / job["profile"] / job["revision"]
        total = complete = partial = 0
        for path, target, _ in job["files"]:
            total += target
            file = folder / path
            if size(file) == target:
                complete += target
            else:
                partial += min(target, size(file.with_name(file.name + ".part")))
        remaining += total - complete - partial
        marker = folder / ".ready"
        models.append(dict(profile=job["profile"], total=total, complete=complete,
                           partial=partial, progress=round(100*(complete+partial)/total,2),
                           ready=complete == total and marker.is_file() and
                           marker.read_text().strip() == job["revision"]))
    lock = (config / "wheels.lock.json").read_bytes()
    marker = root / ".runtime"
    runtime = marker.is_file() and marker.read_text().strip() == hashlib.sha256(lock).hexdigest()
    free = shutil.disk_usage(root).free
    return dict(models=models, runtime=runtime, wheels_bytes=sum(v[1] for v in json.loads(lock)),
                first_candidate_ready=runtime and models[0]["ready"],
                free_bytes=free, remaining_weights=remaining,
                headroom_before_runtime=free - remaining - (26 << 30),
                timestamp=int(time.time()))


if __name__ == "__main__":
    print(json.dumps(status(Path.home() / "miro-art"), indent=2))
