#!/usr/bin/env python3
"""Release Gate v46: AI Holiday Logo Studio in /admin/brand."""
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
errors: list[str] = []


def require(cond: bool, msg: str) -> None:
    if not cond:
        errors.append(msg)


def read(rel: str) -> str:
    p = ROOT / rel
    if not p.exists():
        errors.append(f"Missing file: {rel}")
        return ""
    return p.read_text(encoding="utf-8")


def check_rust_delims(code: str, name: str) -> None:
    i, n, line = 0, len(code), 1
    stack = []
    pairs = {")": "(", "]": "[", "}": "{"}
    while i < n:
        ch = code[i]
        if ch == "\n":
            line += 1
            i += 1
            continue
        if code[i:i + 2] == "//":
            nl = code.find("\n", i)
            i = n if nl == -1 else nl
            continue
        if code[i:i + 2] == "/*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if code[i] == "\n":
                    line += 1
                if code[i:i + 2] == "/*":
                    depth += 1
                    i += 2
                elif code[i:i + 2] == "*/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            continue
        if ch == "r" or (ch == "b" and i + 1 < n and code[i + 1] == "r"):
            j = i + (2 if ch == "b" else 1)
            hashes = 0
            while j < n and code[j] == "#":
                hashes += 1
                j += 1
            if j < n and code[j] == '"':
                end_seq = '"' + "#" * hashes
                end = code.find(end_seq, j + 1)
                if end == -1:
                    errors.append(f"{name}:{line}: unterminated raw string")
                    return
                line += code[j:end + len(end_seq)].count("\n")
                i = end + len(end_seq)
                continue
        if ch == '"' or (ch == "b" and i + 1 < n and code[i + 1] == '"'):
            i += 2 if ch == "b" else 1
            while i < n:
                if code[i] == "\\":
                    if i + 1 < n and code[i + 1] == "\n":
                        line += 1
                    i += 2
                    continue
                if code[i] == "\n":
                    line += 1
                if code[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        if ch == "'" or (ch == "b" and i + 1 < n and code[i + 1] == "'"):
            start = i + (2 if ch == "b" else 1)
            if start < n and code[start] == "\\":
                end = code.find("'", start + 2)
                if end != -1 and end - start <= 12:
                    i = end + 1
                    continue
            elif start + 1 < n and code[start + 1] == "'":
                i = start + 2
                continue
            i += 1
            continue
        if ch in "([{":
            stack.append((ch, line))
        elif ch in ")]}":
            if not stack or stack[-1][0] != pairs[ch]:
                errors.append(f"{name}:{line}: unmatched '{ch}'")
                return
            stack.pop()
        i += 1
    if stack:
        errors.append(f"{name}: unclosed delimiters {stack[-3:]}")


# 1. Migration 216 exists and defines brand_saved_logos
mig = read("migrations/20261227000216_brand_ai_logos_v46.sql")
require("CREATE TABLE IF NOT EXISTS brand_saved_logos" in mig, "Migration 216 missing brand_saved_logos")
require("media_url LIKE '/media/images/%'" in mig, "Migration 216 missing media_url constraint")

# 2. Routes wired under admin router
routes_mod = read("crates/app/src/routes/mod.rs")
for path in [
    "/admin/brand/ai/generate",
    "/admin/brand/ai/draft/{id}/discard",
    "/admin/brand/ai/draft/{id}/save",
    "/admin/brand/saved/{id}/apply",
    "/admin/brand/saved/{id}/delete",
]:
    require(path in routes_mod, f"Missing route in routes/mod.rs: {path}")

# 3. Backend security & lifecycle checks in routes/brand.rs
brand_rs = read("crates/app/src/routes/brand.rs")
require("PENDING_LOGO_DRAFTS" in brand_rs, "Missing in-memory pending draft buffer")
require("entry.owner_id == actor.user_id" in brand_rs, "Pending draft missing owner_id isolation check")
require(brand_rs.count("require_same_origin(&state, &headers)?") >= 6, "Not all mutating brand POST routes call require_same_origin")
require("media::import(&state, Some(actor.user_id), &draft.png_bytes, false)" in brand_rs, "ai_save must import PNG via media::import")
require("ops::record_audit(" in brand_rs, "Missing ops::record_audit in brand.rs")

# 3b. SQL $N vs .bind() parity in routes/brand.rs
for m in re.finditer(r'sqlx::query(?:_as|_scalar)?\(\s*"(.*?)"\s*,?\s*\)(.*?);', brand_rs, re.S):
    sql_body, chain = m.group(1), m.group(2)
    placeholders = {int(x) for x in re.findall(r'\$(\d+)', sql_body)}
    max_p = max(placeholders) if placeholders else 0
    binds = len(re.findall(r'\.bind\(', chain))
    require(max_p == binds, f"SQL placeholder/bind mismatch in brand.rs: max ${max_p} != {binds} binds")

# 4. AI image generator + SSRF guard in ai_provider.rs
ai_prov = read("crates/app/src/services/ai_provider.rs")
require("pub image_model: String" in ai_prov, "Settings missing image_model")
require("pub async fn generate_brand_logo" in ai_prov, "Provider missing generate_brand_logo")
require("is_public_ip" in ai_prov and "169.254.169.254" in ai_prov, "Missing SSRF IP validation in ai_provider.rs")
require("normalize_brand_logo_png" in ai_prov, "Missing PNG normalization/sanitization")

# 5. Template & JS CSP / XSS checks
tpl = read("crates/templates/templates/admin_brand.html")
require('id="brand-ai-studio"' in tpl, "admin_brand.html missing #brand-ai-studio")
for marker in [
    "data-ai-generate",
    "data-ai-save-apply",
    "data-ai-save-future",
    "data-ai-discard",
    "data-saved-logos",
    "Сохранить и установить на сайте",
    "Сохранить на будущее",
    "Удалить без сохранения",
]:
    require(marker in tpl, f"admin_brand.html missing {marker}")
require("onclick=" not in tpl.lower() and "onerror=" not in tpl.lower(), "Inline event handler forbidden by CSP in admin_brand.html")

js = read("crates/templates/static/js/admin-brand.js")
require("innerHTML" not in js and "outerHTML" not in js, "admin-brand.js must not use innerHTML/outerHTML")
require("isSafePreviewDataUrl" in js and "isSafeMediaUrl" in js, "admin-brand.js missing URL scheme guards")

# 6. JS syntax check via node --check
proc = subprocess.run(["node", "--check", str(ROOT / "crates/templates/static/js/admin-brand.js")], capture_output=True, text=True)
require(proc.returncode == 0, f"admin-brand.js syntax error: {proc.stderr}")

# 7. Lexer-aware delimiter balance check on all modified Rust files
for rel in [
    "crates/app/src/routes/brand.rs",
    "crates/app/src/routes/mod.rs",
    "crates/app/src/services/ai_provider.rs",
    "crates/app/src/routes/ai.rs",
    "crates/templates/src/brand.rs",
    "crates/templates/src/lib.rs",
]:
    check_rust_delims(read(rel), rel)

# 8. Check no forbidden payment terms introduced
forbidden = [bytes.fromhex("796f6f6b61737361").decode(), bytes.fromhex("796f6f6d6f6e6579").decode()]
for rel in [
    "crates/app/src/routes/brand.rs",
    "crates/app/src/services/ai_provider.rs",
    "crates/templates/templates/admin_brand.html",
    "crates/templates/static/js/admin-brand.js",
    "docs/agents/26-brand-ai-logo-studio-v46.md",
]:
    low = read(rel).lower()
    for term in forbidden:
        require(term not in low, f"Forbidden term found in {rel}")

if errors:
    print("RELEASE GATE v46 FAILED:")
    for e in errors:
        print(" -", e)
    sys.exit(1)

print("RELEASE GATE v46 PASSED (all checks green)")
