#!/usr/bin/env python3
"""Smart OpenCart/ocStore Release Scanner (v40).

Validates a module ZIP archive without extracting untrusted files to disk:
- Checks ZIP bomb limits and path traversal entries.
- Parses `install.xml` / `*.ocmod.xml` with XXE/DTD disabled (pure stdlib).
- Scans PHP files for risky constructs (`eval`, `exec`, `shell_exec`, `base64_decode`,
  external HTTP fetches) and PHP 8.x compatibility hints.
- Emits JSON report `{status: "ok"|"warn"|"error", php_compat: [...], findings: [...]}`.
"""
from __future__ import annotations

import json
import re
import sys
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path

MAX_FILES = 5000
MAX_UNCOMPRESSED = 64 * 1024 * 1024
RISKY_PATTERNS = [
    ("critical", "eval_call", re.compile(r"\beval\s*\(", re.I), "Обнаружен вызов eval() — требуется ручная проверка."),
    ("critical", "shell_exec", re.compile(r"\b(shell_exec|passthru|proc_open|popen|system)\s*\(", re.I), "Вызов системной команды из PHP."),
    ("warn", "base64_decode", re.compile(r"\bbase64_decode\s*\(", re.I), "Обфускация или декодирование base64_decode()."),
    ("warn", "external_curl", re.compile(r"curl_init\s*\(\s*['\"]https?://", re.I), "Жёстко заданный внешний URL в curl_init()."),
]
PHP8_REMOVED = [
    ("create_function(", "Удалена в PHP 8.0 (create_function)"),
    ("each(", "Удалена в PHP 8.0 (each)"),
    ("get_magic_quotes_", "Удалена в PHP 8.0 (magic_quotes)"),
    ("${", "Устаревшая интерполяция строк в PHP 8.2+"),
]


def scan_archive(path: Path) -> dict:
    findings: list[dict] = []
    ocmod_count = 0
    php_count = 0
    php8_issues = 0
    total_size = 0

    with zipfile.ZipFile(path, "r") as zf:
        infos = zf.infolist()
        if len(infos) > MAX_FILES:
            return {"status": "error", "php_compat": [], "findings": [{"severity": "critical", "code": "zip_too_many_entries", "message": "Превышен лимит файлов в архиве."}]}
        for info in infos:
            name = info.filename
            if name.startswith("/") or ".." in name.replace("\\", "/").split("/"):
                findings.append({"severity": "critical", "code": "path_traversal", "file": name, "message": "Недопустимый путь в архиве."})
                continue
            total_size += info.file_size
            if total_size > MAX_UNCOMPRESSED:
                return {"status": "error", "php_compat": [], "findings": [{"severity": "critical", "code": "zip_bomb", "message": "Превышен лимит распакованного размера."}]}
            if name.endswith("install.xml") or name.endswith(".ocmod.xml"):
                ocmod_count += 1
                raw = zf.read(info).decode("utf-8", errors="replace")
                if "<!DOCTYPE" in raw.upper() or "<!ENTITY" in raw.upper():
                    findings.append({"severity": "critical", "code": "ocmod_dtd", "file": name, "message": "DOCTYPE/ENTITY запрещены в OCMOD XML."})
                    continue
                try:
                    root = ET.fromstring(raw)
                    if root.tag != "modification":
                        findings.append({"severity": "warn", "code": "ocmod_root", "file": name, "message": f"Ожидается корневой тег <modification>, найден <{root.tag}>."})
                except ET.ParseError as exc:
                    findings.append({"severity": "error", "code": "ocmod_xml_invalid", "file": name, "message": f"Невалидный XML: {exc}"})
            elif name.endswith(".php") and info.file_size <= 512_000:
                php_count += 1
                src = zf.read(info).decode("utf-8", errors="replace")
                for sev, code, pat, msg in RISKY_PATTERNS:
                    if pat.search(src):
                        findings.append({"severity": sev, "code": code, "file": name, "message": msg})
                for needle, msg in PHP8_REMOVED:
                    if needle in src:
                        php8_issues += 1
                        findings.append({"severity": "warn", "code": "php8_compat", "file": name, "message": msg})

    severities = {f["severity"] for f in findings}
    status = "error" if ("critical" in severities or "error" in severities) else ("warn" if "warn" in severities else "ok")
    php_compat = ["7.4"] if php8_issues > 0 else ["7.4", "8.1", "8.2", "8.3"]
    return {
        "status": status,
        "php_files": php_count,
        "ocmod_files": ocmod_count,
        "php_compat": php_compat,
        "findings": findings[:50],
    }


if __name__ == "__main__":
    if len(sys.argv) != 2:
        print(json.dumps({"error": "usage: release-check-ocmod.py <archive.zip>"}))
        sys.exit(2)
    print(json.dumps(scan_archive(Path(sys.argv[1])), ensure_ascii=False, indent=2))
