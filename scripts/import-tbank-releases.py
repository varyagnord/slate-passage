#!/usr/bin/env python3
"""Copy the verified T-Bank installers into the private release store."""
from argparse import ArgumentParser
import hashlib
import os
from pathlib import Path
from tempfile import NamedTemporaryFile

HASHES = {'tbank_opencart21_v3.15.3.ocmod.zip': '92c5e505a084f4117ec4aa39d0009b19d9d973842532adfccecc8652e654b17b', 'tbank_opencart23-3x_v3.15.3.ocmod.zip': '2f8fc77c8fa435b7fef0f3d7dae289759f5963465ee4d140ee0d11ab1339c723', 'tbank.ocmod.zip': '79a17edefbb831d14c5d4961175e8c8c5c1b978e58db0c7dc49daba2c719777a'}

def main():
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path, default=Path("storage/releases"), nargs="?")
    args = parser.parse_args()
    archives = {name: (args.source / name).read_bytes() for name in HASHES}
    for name, blob in archives.items():
        if hashlib.sha256(blob).hexdigest() != HASHES[name]:
            parser.error(f"Checksum mismatch: {name}")
    root = args.destination / "tbank-3.15.3"
    root.mkdir(mode=0o750, parents=True, exist_ok=True)
    for name, blob in archives.items():
        target = root / name
        if target.is_file() and target.read_bytes() == blob:
            continue
        with NamedTemporaryFile(dir=root, delete=False) as pending:
            path = Path(pending.name)
            try:
                pending.write(blob)
                pending.flush()
                os.fsync(pending.fileno())
                path.chmod(0o640)
                path.replace(target)
            finally:
                path.unlink(missing_ok=True)
        print(name)

if __name__ == "__main__":
    main()
