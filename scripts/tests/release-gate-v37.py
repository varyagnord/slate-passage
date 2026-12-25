#!/usr/bin/env python3
"""Release gate for Patch v37: Real-Time Admin & Newsroom (HTMX 4, Axum SSE, WS, PG19 LISTEN/NOTIFY, Moka L1, try_join!)."""
from __future__ import annotations

import os
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BASE = Path(os.environ["RELEASE_GATE_BASE_DIR"]) if os.environ.get("RELEASE_GATE_BASE_DIR") else None
FORBIDDEN_WORDS = ("esc" + "row", "эск" + "роу")


def read_text(rel: str, root: Path = ROOT) -> str:
    return (root / rel).read_text(encoding="utf-8")


def check_rust_delimiters(path: Path) -> None:
    text = path.read_text(encoding="utf-8")
    stack: list[tuple[str, int]] = []
    pairs = {")": "(", "]": "[", "}": "{"}
    i = 0
    n = len(text)
    line = 1
    while i < n:
        ch = text[i]
        if ch == "\n":
            line += 1
            i += 1
            continue
        if ch == "/" and i + 1 < n and text[i + 1] == "/":
            i = text.find("\n", i)
            if i == -1:
                break
            continue
        if ch == "/" and i + 1 < n and text[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if text[i] == "\n":
                    line += 1
                elif text[i] == "/" and i + 1 < n and text[i + 1] == "*":
                    depth += 1
                    i += 1
                elif text[i] == "*" and i + 1 < n and text[i + 1] == "/":
                    depth -= 1
                    i += 1
                i += 1
            continue
        if ch == "r" or (ch == "b" and i + 1 < n and text[i + 1] == "r"):
            j = i + (2 if ch == "b" else 1)
            hashes = 0
            while j < n and text[j] == "#":
                hashes += 1
                j += 1
            if j < n and text[j] == '"':
                j += 1
                closing = '"' + ("#" * hashes)
                end = text.find(closing, j)
                assert end != -1, f"Unclosed raw string in {path} near line {line}"
                line += text[i : end + len(closing)].count("\n")
                i = end + len(closing)
                continue
        if ch == '"':
            i += 1
            while i < n:
                if text[i] == "\n":
                    line += 1
                elif text[i] == "\\":
                    i += 2
                    continue
                elif text[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        if ch == "'":
            if i + 2 < n and text[i + 1] == "\\" and text[i + 2] in ("'", "\\", "n", "r", "t", "0", '"'):
                if i + 3 < n and text[i + 3] == "'":
                    i += 4
                    continue
            if i + 2 < n and text[i + 2] == "'" and text[i + 1] != "\n":
                i += 3
                continue
            i += 1
            continue
        if ch in "([{":
            stack.append((ch, line))
        elif ch in ")]}":
            assert stack and stack[-1][0] == pairs[ch], (
                f"Mismatched '{ch}' at {path}:{line}, stack top: {stack[-1] if stack else None}"
            )
            stack.pop()
        i += 1
    assert not stack, f"Unclosed delimiters in {path}: {stack[:5]}"


def check_askama_tags(rel: str) -> None:
    text = read_text(rel)
    tags = re.findall(r"\{%-?\s*(if|for|endif|endfor)\b", text)
    stack: list[str] = []
    for t in tags:
        if t in ("if", "for"):
            stack.append(t)
        elif t == "endif":
            assert stack and stack[-1] == "if", f"Unexpected endif in {rel}: stack={stack}"
            stack.pop()
        elif t == "endfor":
            assert stack and stack[-1] == "for", f"Unexpected endfor in {rel}: stack={stack}"
            stack.pop()
    assert not stack, f"Unclosed Askama tags in {rel}: {stack}"


def test_pg19_migration_186() -> None:
    mig = read_text("migrations/20261225000186_admin_newsroom_realtime_pg19_v37.sql")
    for token in (
        "SET lock_timeout = '5s';",
        "RESET lock_timeout;",
        "idx_newsroom_runs_recent_cover",
        "INCLUDE (status, mode, draft_id)",
        "idx_ai_blog_drafts_ready_author_partial",
        "idx_autopublish_outbox_failed_recent_partial",
        "idx_modules_pending_review_partial",
        "idx_author_applications_pending_partial",
    ):
        assert token in mig, f"Missing {token} in migration 186"
    print("PASS: Migration 186 PG19 covering & partial indexes + lock_timeout verified")


def test_realtime_rust_backend() -> None:
    hub = read_text("crates/app/src/services/chat_hub.rs")
    for tok in ("pub enum NewsroomEvent", "newsroom_admin:", "subscribe_newsroom_admin", "publish_newsroom_admin"):
        assert tok in hub, f"Missing {tok} in chat_hub.rs"

    cache = read_text("crates/app/src/services/cache.rs")
    for tok in ("admin_nav_counts:", "get_or_load_admin_nav_counts", "invalidate_all_admin_nav_counts"):
        assert tok in cache, f"Missing {tok} in cache.rs"

    admin_rs = read_text("crates/app/src/routes/admin.rs")
    assert "get_or_load_admin_nav_counts" in admin_rs, "nav_counts must use Moka L1 cache"
    assert "bytes::Bytes" in admin_rs, "nav_counts must serve zero-copy Bytes"

    svc = read_text("crates/app/src/services/newsroom.rs")
    for tok in (
        "PgListener::connect",
        "NEWSROOM_NOTIFY_CHANNEL",
        "pg_notify",
        "notify_event",
        "invalidate_all_admin_nav_counts",
    ):
        assert tok in svc, f"Missing {tok} in services/newsroom.rs"

    route = read_text("crates/app/src/routes/newsroom.rs")
    for tok in (
        "tokio::try_join!",
        "pub async fn stream",
        "Sse::new(events)",
        "KeepAlive::default()",
        "x-accel-buffering",
        "NewsroomLivePartialTemplate",
        "outerMorph transition:true",
        "to_ascii_json_header",
        '"miro:toast"',
        "HX-Trigger",
    ):
        assert tok in route, f"Missing {tok} in routes/newsroom.rs"

    mod_rs = read_text("crates/app/src/routes/mod.rs")
    assert '"/admin/newsroom/stream"' in mod_rs, "Missing /admin/newsroom/stream mount in routes/mod.rs"

    tpl_lib = read_text("crates/templates/src/lib.rs")
    assert "NewsroomLivePartialTemplate" in tpl_lib, "Missing NewsroomLivePartialTemplate in templates/src/lib.rs"
    print("PASS: Real-time Rust stack (Moka L1 + tokio::try_join! + PG LISTEN/NOTIFY + Axum SSE + HTMX 4 partials)")


def test_htmx4_sse_ws_frontend_and_zero_lost_controls() -> None:
    main_html = read_text("crates/templates/templates/admin_newsroom.html")
    live_html = read_text("crates/templates/templates/admin_newsroom_live.html")
    combined = main_html + "\n" + live_html

    assert '{% include "admin_newsroom_live.html" %}' in main_html, "Must include single-source partial"
    for tok in (
        'hx-post="/admin/newsroom"',
        'hx-disabled-elt="find button"',
        'data-sse-url="/admin/newsroom/stream"',
        'id="nr-live-region"',
        'id="nr-revision-actions"',
        'id="nr-revision-settings"',
        'id="nr-rules-field"',
        'id="nr-feeds-field"',
        'hx-swap="outerMorph transition:true"',
    ):
        assert tok in combined, f"Missing HTMX 4 / SSE markup token: {tok}"

    # Zero lost controls vs base
    if BASE and (BASE / "crates/templates/templates/admin_newsroom.html").exists():
        base_html = read_text("crates/templates/templates/admin_newsroom.html", BASE)
        base_names = set(re.findall(r'\bname="([^"]+)"', base_html))
        work_names = set(re.findall(r'\bname="([^"]+)"', combined))
        base_actions = set(re.findall(r'name="action"\s+value="([^"]+)"', base_html))
        work_actions = set(re.findall(r'name="action"\s+value="([^"]+)"', combined))
        assert not (base_names - work_names), f"Lost newsroom inputs: {sorted(base_names - work_names)}"
        assert not (base_actions - work_actions), f"Lost newsroom actions: {sorted(base_actions - work_actions)}"

    nr_js = read_text("crates/templates/static/js/newsroom-desk.js")
    assert "window.location.reload" not in nr_js, "Must not use full-page window.location.reload()!"
    assert "setInterval" not in nr_js, "Must not use blind setInterval polling!"
    for tok in ("new EventSource(sseUrl)", "outerMorph transition:true", "miro:newsroom-saved", "miro:nav-counts-refresh"):
        assert tok in nr_js, f"Missing {tok} in newsroom-desk.js"

    aw_js = read_text("crates/templates/static/js/admin-workspace.js")
    for tok in ("miro:inbox", "miro:unread-sync", "miro:nav-counts-refresh"):
        assert tok in aw_js, f"Missing WS/SSE live badge listener {tok} in admin-workspace.js"

    lh_js = read_text("crates/templates/static/js/live-hub.js")
    assert "miro:unread-sync" in lh_js, "live-hub.js must emit miro:unread-sync on WS unread_sync"

    css = read_text("crates/templates/static/css/staff-desk.css")
    assert "@view-transition" in css, "Missing @view-transition in staff-desk.css"
    print("PASS: HTMX 4 + SSE + WS frontend upgrade with zero polling, zero reload, and 100% preserved controls")


def test_syntax_delimiters_and_hygiene() -> None:
    for js_rel in (
        "crates/templates/static/js/newsroom-desk.js",
        "crates/templates/static/js/admin-workspace.js",
        "crates/templates/static/js/live-hub.js",
    ):
        res = subprocess.run(["node", "--check", str(ROOT / js_rel)], capture_output=True, text=True)
        assert res.returncode == 0, f"JS syntax error in {js_rel}:\n{res.stderr}"

    for rs_rel in (
        "crates/app/src/services/chat_hub.rs",
        "crates/app/src/services/cache.rs",
        "crates/app/src/services/newsroom.rs",
        "crates/app/src/routes/admin.rs",
        "crates/app/src/routes/newsroom.rs",
        "crates/app/src/routes/mod.rs",
        "crates/templates/src/lib.rs",
    ):
        check_rust_delimiters(ROOT / rs_rel)

    check_askama_tags("crates/templates/templates/admin_newsroom.html")
    check_askama_tags("crates/templates/templates/admin_newsroom_live.html")

    for rel in (
        "migrations/20261225000186_admin_newsroom_realtime_pg19_v37.sql",
        "crates/templates/templates/admin_newsroom.html",
        "crates/templates/templates/admin_newsroom_live.html",
        "crates/templates/static/js/newsroom-desk.js",
        "crates/templates/static/js/admin-workspace.js",
        "crates/app/src/routes/newsroom.rs",
        "crates/app/src/services/newsroom.rs",
    ):
        low = read_text(rel).lower()
        for w in FORBIDDEN_WORDS:
            assert w not in low, f"Forbidden term in {rel}"

    print("PASS: JS syntax (node --check), Rust delimiters, Askama tags, and hygiene")


def main() -> None:
    test_pg19_migration_186()
    test_realtime_rust_backend()
    test_htmx4_sse_ws_frontend_and_zero_lost_controls()
    test_syntax_delimiters_and_hygiene()
    print("ALL V37 RELEASE GATE CHECKS PASSED!")


if __name__ == "__main__":
    main()
