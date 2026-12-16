"""Install the locked CPython 3.13 environment offline, without opening CUDA."""
from pathlib import Path
import json
import shutil
import subprocess
from urllib.parse import unquote, urlsplit

SMOKE = """
import torch, torchvision
from diffusers import Flux2KleinPipeline, ZImagePipeline, QwenImageEditPlusPipeline
from PIL import features
assert torch.version.cuda == "12.8" and "sm_86" in torch._C._cuda_getArchFlags().split()
assert features.check("avif")
print("offline runtime OK", torch.__version__)
"""


def prepare(base, root, reserve, receive, digest):
    python = base.parent / 'venv/bin/python'
    lock = base / 'wheels.lock.json'
    version = digest(lock, False)
    marker = root / '.runtime'
    if marker.is_file() and marker.read_text() == version:
        return
    cache = root / 'wheels'
    entries = []
    for url, size, sha in json.loads(lock.read_text()):
        parsed = urlsplit(url)
        filename = unquote(parsed.path.split('/')[-1])
        if (parsed.scheme != 'https' or parsed.hostname not in
                {'files.pythonhosted.org', 'download-r2.pytorch.org'}
                or Path(filename).name != filename or not filename.endswith('.whl')):
            raise ValueError(url)
        path = cache / filename
        receive(url, path, size, sha)
        entries.append(f'{path.as_uri()} --hash=sha256:{sha}\n')
    if shutil.disk_usage(root).free < reserve + 10 * 1024**3:
        raise RuntimeError('Insufficient temporary storage for installation')
    req = cache / 'requirements.txt'
    req.write_text(''.join(entries))
    pip = [python, '-I', '-m', 'pip', '--isolated', '--disable-pip-version-check']
    subprocess.run([*pip, 'install', '--no-index', '--no-cache-dir', '--no-deps',
                    '--require-hashes', '--only-binary=:all:', '-r', req], check=True)
    subprocess.run([*pip, 'check'], check=True)
    subprocess.run([python, '-I', '-c', SMOKE], check=True)
    tmp = marker.with_suffix('.tmp')
    tmp.write_text(version)
    tmp.replace(marker)
    for url, _, _ in json.loads(lock.read_text()):
        (cache / unquote(urlsplit(url).path.split('/')[-1])).unlink()
    req.unlink()


def verify_snapshot(folder, plan):
    paths = {folder / name for name, _, _ in plan['files']}
    for path in paths:
        if path.name.endswith('.safetensors.index.json'):
            shards = set(json.loads(path.read_text())['weight_map'].values())
            if not shards or any(path.parent / shard not in paths for shard in shards):
                raise ValueError(f'Incomplete shard list in {path}')
        if path.suffix == '.safetensors':
            with path.open('rb') as stream:
                length = int.from_bytes(stream.read(8), 'little')
                if not 0 < length <= 100_000_000:
                    raise ValueError(path)
                tensors = json.loads(stream.read(length))
            tensors.pop('__metadata__', None)
            end = 0
            for first, last in sorted(t['data_offsets'] for t in tensors.values()):
                if first != end or last < first:
                    raise ValueError(path)
                end = last
            if not tensors or end + length + 8 != path.stat().st_size:
                raise ValueError(path)
