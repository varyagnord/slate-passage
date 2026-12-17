"""Offline gate. Never load an incomplete checkpoint or change live model routing."""
import argparse
import hashlib
import json
import struct
from pathlib import Path
import fetch_convrot as lock
import model_cache as cache

ROOT = Path.home() / "miro-art" / "experiments" / "convrot"
FILE = ROOT / lock.REV / lock.FILE


def check_inputs():
    cases = json.loads(Path(__file__).with_name("edit-cases.json").read_bytes())
    if len(cases) != 16 or len({c["id"] for c in cases}) != 16:
        raise ValueError("Incomplete benchmark")
    for case in cases:
        path = ROOT / "cases" / f"{case['id']:02d}.avif"
        if path.is_symlink() or hashlib.sha256(path.read_bytes()).hexdigest() != case["sha256"]:
            raise ValueError(f"Different source {case['id']}")
    return cases


def inspect(path):
    if path.is_symlink() or not path.is_file():
        raise ValueError("Regular file required")
    with path.open("rb") as f:
        n, = struct.unpack("<Q", f.read(8))
        if not 0 < n <= 8 << 20:
            raise ValueError("Unexpected header length")
        h = json.loads(f.read(n))
        h.pop("__metadata__", None)
        layers = [k[:-7] for k, v in h.items() if k.endswith(".weight") and v["dtype"] == "I8"]
        if len(layers) != 840:
            raise ValueError("Unexpected number of quantized layers")
        if max(v['data_offsets'][1] for v in h.values()) + 8 + n != lock.SIZE:
            raise ValueError("Invalid declared size")
        for layer in layers:
            weight = h[layer + ".weight"]
            scale = h[layer + ".weight_scale"]
            meta = h[layer + ".comfy_quant"]
            if scale["shape"] != [weight["shape"][0], 1] or scale["dtype"] != "F32" or meta["dtype"] != "U8":
                raise ValueError("Unexpected scale/rotation layout")
        if path != FILE:
            print("Header only", len(layers), path.stat().st_size, "/", lock.SIZE)
            return
        if path.stat().st_size != lock.SIZE:
            raise ValueError("Incomplete checkpoint")
        configs = set()
        for layer in layers:
            a, b = h[layer + ".comfy_quant"]["data_offsets"]
            if not 0 < b-a <= 4096:
                raise ValueError("Invalid metadata length")
            f.seek(8+n+a)
            cfg = json.loads(f.read(b-a))
            if cfg.get("convrot_groupsize") != 256 or cfg.get("convrot") is not True or cfg.get("format") != "int8_tensorwise":
                raise ValueError("Unrecognized rotation, review loader")
            configs.add(json.dumps(cfg, sort_keys=True))
        print("Metadata", sorted(configs))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--warm-mib", choices=(0, 4096, 8192, 16384, 19550), type=int, default=0)
    args = parser.parse_args()
    cases = check_inputs()
    print("Verified fixtures", len(cases))
    if not FILE.exists():
        inspect(FILE.with_suffix(".safetensors.part"))
        if args.warm_mib:
            raise ValueError("Incomplete checkpoint")
        return
    inspect(FILE)
    # The downloader checks the pinned digest before the atomic rename.
    # Run the independent integrity pass separately from latency measurements.
    if not args.warm_mib:
        with FILE.open("rb") as f:
            if hashlib.file_digest(f, "sha256").hexdigest() != lock.SHA:
                raise ValueError("Digest mismatch")
        tmp = ROOT / ".verified.tmp"
        tmp.write_text(json.dumps({"sha256":lock.SHA,"revision":lock.REV,"cases":len(cases),"layers":840}))
        tmp.replace(ROOT / "verified.json")
        print("Verified SHA-256")
        return
    if json.loads((ROOT / "verified.json").read_text())["sha256"] != lock.SHA:
        raise ValueError("Missing validation")
    if not cache.idle() or cache.stop_reason(True, cache.swapout()):
        raise RuntimeError("Busy")
    mib = min(args.warm_mib, cache.available()-12288)
    if mib < 1024:
        raise RuntimeError("Insufficient reserve")
    cache.prime([FILE], mib, 192, background=True)


if __name__ == "__main__":
    main()
