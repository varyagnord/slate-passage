#!/usr/bin/env python3
"""Build a Caddy route and RFC 9842 DCB/DCZ sidecars from trusted asset trees."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import base64
import hashlib
import json
from pathlib import Path
import re
import subprocess

MAX = 4 * 1024 * 1024
MAGIC = bytes.fromhex("5e 2a 4d 18 20 00 00 00")
TYPES = {".js": "text/javascript", ".css": "text/css", ".wasm": "application/wasm"}


def manifest(root):
    entries = {}
    for key, url in json.loads((root / ".asset-manifest.json").read_text()).items():
        if not re.fullmatch(r"/static/[a-zA-Z0-9._/-]+\.(js|css|wasm)", key):
            continue
        name = key.removeprefix("/static/")
        if any(part in ("", ".", "..") for part in name.split("/")):
            raise ValueError(key)
        if not re.fullmatch(r"/static/v/[0-9a-f]{24}/" + re.escape(name), url):
            raise ValueError(url)
        path = root / url.removeprefix("/static/")
        if not path.resolve().is_relative_to(root.resolve()) or path.stat().st_size > MAX:
            continue
        digest = hashlib.sha256(path.read_bytes()).digest()
        if digest.hex()[:24] != url.split("/")[3]:
            raise ValueError("Fingerprint mismatch " + url)
        entries[key] = (url, path, digest)
    return entries


def verified_cache(bundle):
    """The index only suggests candidates. Check bytes and decode on every reuse."""
    entries = {}
    if bundle and (bundle / 'static.caddy').is_file():
        for line in (bundle / 'static.caddy').read_text().splitlines():
            if line.startswith('/static/v/') and '|:' in line:
                entry, name, _ = line.split()
                if re.fullmatch(r'[a-f0-9]{64}\.dc[bz]', name):
                    url, available = entry.split('|')
                    entries[url, base64.b64decode(available.strip(':'), validate=True), name[-3:]] = bundle / name
    return entries


def encode(base, target, codec, cached=None):
    if cached and cached.is_file() and not cached.is_symlink() and cached.stat().st_size <= MAX:
        data = cached.read_bytes()
        header = (b"\xffDCB" if codec == "dcb" else MAGIC) + base[2]
        if data.startswith(header) and hashlib.sha256(data).hexdigest() == cached.stem:
            cmd = (["brotli", "-D", str(base[1]), "-dc"] if codec == "dcb" else
                   ["zstd", "-q", "--patch-from=" + str(base[1]), "-dc"])
            if subprocess.check_output(cmd, input=data[len(header):]) == target[1].read_bytes():
                return data

    if codec == "dcb":
        prefix = ["brotli", "-D", str(base[1]), "-c"]
        stream = subprocess.check_output(prefix + ["-q", "11", "-w", "22", str(target[1])])
        if subprocess.check_output(prefix + ["-d"], input=stream) != target[1].read_bytes():
            raise ValueError("Invalid Brotli delta " + target[0])
        return b"\xffDCB" + base[2] + stream
    # Raw prefix, no trained dictionary ID. Bound both inputs to 4 MiB.
    prefix = ["zstd", "-q", "--patch-from=" + str(base[1]), "-c"]
    frame = subprocess.check_output(prefix + ["-19", str(target[1])])
    if target[1].stat().st_size >= 1024 * 1024:
        # Keep level 19 if the extra offline work does not reduce the response.
        ultra = subprocess.check_output(prefix + ["--ultra", "-22", str(target[1])])
        frame = min(frame, ultra, key=len)
    wire = MAGIC + base[2] + frame
    if subprocess.check_output(prefix + ["-d"], input=wire[40:]) != target[1].read_bytes():
        raise ValueError("Invalid delta " + target[0])
    return wire


def build(current, previous, out, remote, *, workers=4, reuse=None):
    if not re.fullmatch(r"/var/lib/(?:caddy/)?miro-cdt/[a-z0-9-]+", remote):
        raise ValueError(remote)
    assets = manifest(current)
    roots = [previous] if isinstance(previous, Path) else previous or []
    old = [manifest(tree) for tree in roots]
    out.mkdir(exist_ok=False)
    rows, jobs = [], []
    for key, target in sorted(assets.items()):
        url, path, digest = target
        br, zst = (Path(str(path) + suffix) for suffix in (".br", ".zst"))
        if not (br.is_file() and zst.is_file()):
            continue
        best = min(br.stat().st_size, zst.stat().st_size)
        if best >= path.stat().st_size:
            continue
        pattern = "-"
        if best >= 1024:
            pattern = "/static/v/*/" + key[8:]
            if key == "/static/js/symbols.min.js":
                pattern = "/static/v/*/js/symbols*.min.js"
            elif path.suffix == ".wasm" and path.name in ("avif-mt.wasm", "avif_enc.wasm"):
                pattern = "/static/v/*/image-editor/avif*.wasm"
        bases = [tree.get(key) for tree in old]
        if re.fullmatch(r"/static/js/symbols-[a-z]+\.min\.js", key):
            bases.append(assets.get("/static/js/symbols.min.js"))
        if path.name in ("avif-mt.wasm", "avif_enc.wasm"):
            other = "avif_enc.wasm" if path.name == "avif-mt.wasm" else "avif-mt.wasm"
            bases.append(assets.get("/static/image-editor/" + other))
        seen = {digest}
        for base in bases:
            if not base or base[2] in seen or best < 1024:
                continue
            seen.add(base[2])
            jobs.append((base, target, best))
        rows.append((url, "br" if best < zst.stat().st_size else "-", pattern))
    deltas = {"dcb": [], "dcz": []}
    eligible = set()
    cache = verified_cache(reuse)
    with ThreadPoolExecutor(max_workers=workers) as pool:
        tasks = [(base, target, best, codec, pool.submit(encode, base, target, codec,
                     cache.get((target[0], base[2], codec))))
                 for base, target, best in jobs for codec in deltas]
        for base, target, best, codec, task in tasks:
            wire = task.result()
            if len(wire) + 512 >= best or len(wire) > best * 0.85:
                continue
            filename = hashlib.sha256(wire).hexdigest() + "." + codec
            (out / filename).write_bytes(wire)
            available = ":" + base64.b64encode(base[2]).decode() + ":"
            deltas[codec].append((target[0], available, filename, TYPES[target[1].suffix]))
            eligible.add(target[0])
            print(base[0], target[0], best, codec, len(wire))
    if not rows:
        raise ValueError("Empty asset tree")
    # Keep the application as fallback, including all ranges and weighted requests.
    lines = ["route /static/v/* {", "map {path} {miroBr} {miroDict} {miroDelta} {"]
    lines += [" ".join((*row, "yes" if row[0] in eligible else "-")) for row in rows]
    lines += ["default - - -", "}", """
vars miroPattern {miroDict}
@publishDict {
    method GET HEAD
    not vars {miroDict} -
}
header @publishDict {
    Use-As-Dictionary `match="{http.vars.miroPattern}"`
    match status 200
}
@varyDelta vars {miroDelta} yes
header @varyDelta +Vary Available-Dictionary
"""]
    for codec, variants in deltas.items():
        if not variants:
            continue
        lines += ["map {path}|{http.request.header.Available-Dictionary} {CODECFile} {CODECMime} {".replace("CODEC", codec)]
        lines += [f"{url}|{available} {file} {mime}" for url, available, file, mime in variants]
        lines += ["default - -", "}", """
@useCODEC {
    method GET HEAD
    vars {miroDelta} yes
    not vars {CODECFile} -
    header !Range
    header_regexp acceptCODEC Accept-Encoding ^(?:[a-z0-9_-]+,[[:blank:]]*)*CODEC(?:,[[:blank:]]*[a-z0-9_-]+)*$
    file {
        root REMOTE
        try_files /{CODECFile}
    }
}
handle @useCODEC {
    root * REMOTE
    vars miroContentType {CODECMime}
    rewrite * /{CODECFile}
    header {
        Content-Type {http.vars.miroContentType}
        Content-Encoding CODEC
        Cache-Control "public, max-age=31536000, immutable"
        >Vary "Accept-Encoding, Available-Dictionary"
        X-Content-Type-Options nosniff
    }
    file_server
}
""".replace("REMOTE", remote).replace("CODEC", codec)]
    lines.append("""
@preferBr {
    method GET HEAD
    vars {miroBr} br
    header !Range
    header_regexp miroBrAE Accept-Encoding ^(?:[a-z0-9_-]+,[[:blank:]]*)*br(?:,[[:blank:]]*[a-z0-9_-]+)*$
}
request_header @preferBr Accept-Encoding br
}
""")
    (out / "static.caddy").write_text("\n".join(lines))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("current", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("remote")
    parser.add_argument("--previous", type=Path, action="append", help="repeat for retained dictionary versions")
    args = parser.parse_args()
    build(args.current, args.previous, args.out, args.remote)
