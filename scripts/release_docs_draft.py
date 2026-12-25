"""Offline author aid. Never execute, extract, or send installer contents to a model."""

import argparse
import hashlib
import io
import json
import re
import stat
import zipfile
from pathlib import Path, PurePosixPath

MIB = 1024 * 1024
LABEL = re.compile(r"""^\s*\$_\[['"]([\w.-]+)['"]\]\s*=\s*'([^'\r\n]{3,140})';\s*$""", re.M)


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def digest(blob):
    return hashlib.sha256(blob).hexdigest()


def scan(blob):
    files, labels = {}, {}
    total = count = 0

    def visit(data, depth):
        nonlocal total, count
        check(len(data) <= 32 * MIB, "large archive")
        with zipfile.ZipFile(io.BytesIO(data)) as archive:
            for info in archive.infolist():
                count += 1
                name = info.filename
                path = PurePosixPath(name)
                check(
                    count <= 5000
                    and not path.is_absolute()
                    and ".." not in path.parts
                    and "\\" not in name
                    and ":" not in name
                    and len(name) < 400
                    and info.orig_filename == name
                    and not stat.S_ISLNK(info.external_attr >> 16)
                    and not info.flag_bits & 1,
                    "unsupported ZIP member",
                )
                if info.is_dir():
                    continue
                total += info.file_size
                check(
                    info.file_size <= 32 * MIB and total <= 160 * MIB,
                    "unpacked budget exceeded",
                )
                content = archive.read(info)
                if name.lower().endswith(".zip"):
                    check(
                        depth == 0 and name.endswith(".ocmod.zip"),
                        "unexpected nested installer",
                    )
                    visit(content, depth + 1)
                    continue
                key = str(path).removeprefix("upload/")
                check(key not in files, "duplicate member")
                files[key] = digest(content)
                if key.endswith(".js") and len(content) <= 2 * MIB:
                    source = content.decode("utf8", errors="replace")
                    for text in re.findall(
                        r'["\x27]([а-яёА-ЯЁA-Za-z0-9 .(),·/+—–!?-]{12,140})["\x27]', source
                    ):
                        if re.search("[а-яёА-ЯЁ]", text) and not re.search(
                            r"\d{7}|[a-zA-Z0-9]{24}", text
                        ):
                            labels[f"{key}#{digest(text.encode())[:12]}"] = text
                if "/language/ru-ru/" in key and key.endswith(".php") and len(content) <= 2 * MIB:
                    for field, text in LABEL.findall(content.decode("utf8", errors="replace")):
                        if (
                            field.startswith(("entry_", "tab_", "button_", "text_"))
                            and re.fullmatch(r"[а-яёА-ЯЁA-Za-z0-9 .(),·/+—–-]{3,100}", text)
                            and re.search("[а-яёА-ЯЁ]", text)
                            and not re.search(r"\d{7}|[a-zA-Z0-9]{24}", text)
                        ):
                            labels[f"{key}#{field}"] = text
        check(files, "empty archive")

    visit(blob, 0)
    return files, labels


def load(path):
    manifest = json.loads(path.read_text())
    version = manifest["release"]["version"]
    check(re.fullmatch(r"\d+(?:\.\d+){2,3}", version), "version")
    check(
        manifest["schema_version"] == 3 and manifest["release"]["profile"] == "release",
        "profile",
    )
    out, hashes = {}, {}
    for item in manifest["artifacts"]:
        name = item["basename"]
        check(
            Path(name).name == name
            and not (path.parent / name).is_symlink()
            and (path.parent / name).stat().st_size == item["bytes"] <= 32 * MIB,
            "archive path or size",
        )
        blob = (path.parent / name).read_bytes()
        check(digest(blob) == item["sha256"], "archive digest")
        check(item["target"] not in out, "duplicate build")
        out[item["target"]] = scan(blob)
        hashes[name] = digest(blob)
    check(
        set(out) == {"opencart-2.3-3.x", "opencart-4.x"} and len(hashes) == 2,
        "build pair",
    )
    return version, out, hashes


def build(previous, current, notes, output):
    old_version, old, _ = load(previous)
    version, new, hashes = load(current)
    check(
        tuple(map(int, version.split("."))) > tuple(map(int, old_version.split("."))),
        "version order",
    )
    report = {"from": old_version, "to": version, "variants": {}}
    for target, (files, labels) in new.items():
        before, prior = old[target]
        known = set(prior.values())
        report["variants"][target] = {
            "added": sorted(files.keys() - before.keys()),
            "removed": sorted(before.keys() - files.keys()),
            "changed": sorted(k for k in files.keys() & before.keys() if files[k] != before[k]),
            "labels_to_review": {k: v for k, v in labels.items() if v not in known},
        }
    # Only explicit customer-facing release notes are allowed into the draft.
    text = notes.read_text(encoding="utf-8").strip()
    check(
        10 <= len(text) <= 8000 and not re.search(r"(?i)mcp_|Bearer |password=|token=", text),
        "notes",
    )
    draft = {
        "reviewed": False,
        "impact": "review-required",
        "version": version,
        "artifacts": hashes,
        "pages": [
            {
                "kind": "update",
                "slug": "update-" + version.replace(".", "-"),
                "base_sha256": "new",
                "title": "Что изменилось в версии " + version,
                "markdown": "## Что изменилось\n\n" + text,
            }
        ],
    }
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    for name, obj in [("review.json", report), (f"miropencart-v{version}.json", draft)]:
        (output / name).write_text(
            json.dumps(obj, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
        )


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    for key in ["previous", "current", "notes", "output"]:
        cli.add_argument(key, type=Path)
    build(**vars(cli.parse_args()))
