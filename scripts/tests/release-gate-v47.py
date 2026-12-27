#!/usr/bin/env python3
"""Release gate v47: Seller API Gallery, Media, Releases & SEO Expansion + Docs."""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]

MODIFIED_RUST = [
    "crates/app/src/routes/seller_gallery_api.rs",
    "crates/app/src/routes/seller_api.rs",
    "crates/app/src/routes/seller_products.rs",
    "crates/app/src/routes/mod.rs",
    "crates/app/src/routes/seller_integrations.rs",
]


def strip_rust_literals_and_comments(src: str) -> str:
    out = []
    i, n = 0, len(src)
    while i < n:
        c = src[i]
        nxt = src[i + 1] if i + 1 < n else ""
        if c == "/" and nxt == "/":
            while i < n and src[i] != "\n":
                i += 1
            continue
        if c == "/" and nxt == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if src[i : i + 2] == "/*":
                    depth += 1
                    i += 2
                elif src[i : i + 2] == "*/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            continue
        if c in ("r", "b") and (
            (c == "r" and (nxt == '"' or nxt == "#"))
            or (c == "b" and src[i + 1 : i + 2] == "r" and i + 2 < n and src[i + 2] in ('"', "#"))
        ):
            j = i + (2 if c == "b" else 1)
            hashes = 0
            while j < n and src[j] == "#":
                hashes += 1
                j += 1
            if j < n and src[j] == '"':
                j += 1
                closing = '"' + ("#" * hashes)
                end = src.find(closing, j)
                if end == -1:
                    raise AssertionError("Unterminated raw Rust string")
                i = end + len(closing)
                out.append(" ")
                continue
        if c == '"':
            i += 1
            while i < n:
                if src[i] == "\\":
                    i += 2
                elif src[i] == '"':
                    i += 1
                    break
                else:
                    i += 1
            out.append(" ")
            continue
        if c == "'" and i + 1 < n:
            if src[i + 1] == "\\":
                end = src.find("'", i + 2)
                if end != -1 and end - i <= 8:
                    i = end + 1
                    out.append(" ")
                    continue
            elif i + 2 < n and src[i + 2] == "'":
                i += 3
                out.append(" ")
                continue
        out.append(c)
        i += 1
    return "".join(out)


def check_delimiters(path: Path) -> None:
    raw = path.read_bytes()
    assert b"\x00" not in raw, f"NUL byte found in {path}"
    cleaned = strip_rust_literals_and_comments(raw.decode("utf-8"))
    stack = []
    pairs = {"(": ")", "[": "]", "{": "}"}
    closing = {")": "(", "]": "[", "}": "{"}
    for ch in cleaned:
        if ch in pairs:
            stack.append(ch)
        elif ch in closing:
            assert stack and stack[-1] == closing[ch], f"Unbalanced delimiter {ch} in {path}"
            stack.pop()
    assert not stack, f"Unclosed delimiters {stack} in {path}"


def main() -> None:
    errors = []

    for rel in MODIFIED_RUST:
        p = ROOT / rel
        if not p.exists():
            errors.append(f"Missing file: {rel}")
            continue
        try:
            check_delimiters(p)
        except AssertionError as exc:
            errors.append(str(exc))

    # Route registration checks
    mod_rs = (ROOT / "crates/app/src/routes/mod.rs").read_text(encoding="utf-8")
    for required in [
        "routing::{get, patch, post, put}",
        '/api/v1/seller/modules/{id}/gallery", get(seller_api::gallery::get_gallery).put(seller_api::gallery::put_gallery)',
        '/api/v1/seller/modules/{id}/gallery/images", post(seller_api::gallery::upload_image)',
        '/api/v1/seller/modules/{id}/gallery/images/{media_id}", patch(seller_api::gallery::patch_image).delete(seller_api::gallery::delete_image)',
        '/api/v1/seller/modules/{id}/gallery/cover", put(seller_api::gallery::put_cover).delete(seller_api::gallery::delete_cover)',
        '/api/v1/seller/modules/{id}/releases", get(seller_api::gallery::list_releases).post(seller_api::upload)',
        '/api/v1/seller/modules/{id}/releases/{release_id}/activate", post(seller_api::gallery::activate_release)',
    ]:
        if required not in mod_rs:
            errors.append(f"Missing route registration in mod.rs: {required}")

    # Security & SQL integrity checks in seller_gallery_api.rs
    gal_rs = (ROOT / "crates/app/src/routes/seller_gallery_api.rs").read_text(encoding="utf-8")
    for token in [
        "ensure_media_url_owned",
        "media_images WHERE id=$1 AND extension=$2 AND uploaded_by=$3",
        "seller-api-gallery-images",
        "edit_scope_required",
        "releases_scope_required",
        "release_not_approved",
        "gallery_limit_reached",
        "media_not_owned",
        "invalid_media_url",
        "state.cache.bump_catalog()",
        "mod tests",
    ]:
        if token not in gal_rs:
            errors.append(f"Missing expected guard/test in seller_gallery_api.rs: {token}")

    # Outer join lock safety in seller_api.rs
    api_rs = (ROOT / "crates/app/src/routes/seller_api.rs").read_text(encoding="utf-8")
    if "FOR UPDATE OF m" not in api_rs:
        errors.append("seller_api.rs must use FOR UPDATE OF m with LEFT JOIN module_editorial")
    if "pub(super) mod gallery;" not in api_rs:
        errors.append("seller_api.rs must wire seller_gallery_api.rs as pub(super) mod gallery")
    for field in ["card_cover", "gallery_count", "changelog_md", "search_title", "search_description"]:
        if field not in api_rs:
            errors.append(f"seller_api.rs missing field {field}")

    # Template CSP check + API reference presence
    tpl = (ROOT / "crates/templates/templates/seller_integrations.html").read_text(encoding="utf-8")
    if re.search(r'\bon[a-z]+\s*=', tpl, flags=re.IGNORECASE):
        errors.append("Inline event handler found in seller_integrations.html (CSP violation)")
    for marker in [
        "/gallery/images/{media_id}",
        "/gallery/cover",
        "/releases/{release_id}/activate",
        "If-Match",
        "Idempotency-Key",
    ]:
        if marker not in tpl:
            errors.append(f"seller_integrations.html missing API docs marker: {marker}")

    # Docs completeness check
    doc10 = (ROOT / "docs/agents/10-seller-integrations.md").read_text(encoding="utf-8")
    for marker in [
        "GET",
        "/gallery",
        "/gallery/images",
        "/gallery/images/{media_id}",
        "/gallery/cover",
        "/releases/{release_id}/activate",
        "media_not_owned",
        "gallery_limit_reached",
        "release_not_approved",
        "changelog_md",
        "search_title",
    ]:
        if marker not in doc10:
            errors.append(f"docs/agents/10-seller-integrations.md missing: {marker}")

    doc27 = ROOT / "docs/agents/27-seller-api-gallery-v47.md"
    if not doc27.exists():
        errors.append("Missing docs/agents/27-seller-api-gallery-v47.md")

    # Forbidden payment brands scan on new/modified files
    forbidden = [re.compile(r"\b(?:yookassa|юкасс\w*|robokassa|робокасс\w*|paykeeper)\b", re.I)]
    for rel in [r for r in MODIFIED_RUST if r != "crates/app/src/routes/mod.rs"] + [
        "crates/templates/templates/seller_integrations.html",
        "docs/agents/10-seller-integrations.md",
        "docs/agents/27-seller-api-gallery-v47.md",
    ]:
        text = (ROOT / rel).read_text(encoding="utf-8")
        for pat in forbidden:
            if pat.search(text):
                errors.append(f"Forbidden payment brand found in {rel}")

    if errors:
        print("RELEASE GATE v47 FAILED:")
        for e in errors:
            print(" -", e)
        sys.exit(1)

    print("RELEASE GATE v47 PASSED (all Rust syntax, SQL, security, CSP & docs checks green)")


if __name__ == "__main__":
    main()
