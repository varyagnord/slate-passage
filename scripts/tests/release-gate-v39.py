#!/usr/bin/env python3
"""Release Gate v39 — Newsletter & Digest Subscription Engine (152-FZ / RFC 8058 / PG19 Graph / HTMX 4 / SSE / Moka L1)."""
from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FAILS: list[str] = []


def check(cond: bool, msg: str) -> None:
    if not cond:
        FAILS.append(msg)


def read(rel: str) -> str:
    p = ROOT / rel
    if not p.exists():
        FAILS.append(f"missing file: {rel}")
        return ""
    return p.read_text(encoding="utf-8")


def check_rust_delimiters(rel: str) -> None:
    """Lexer-aware delimiter check for Rust files (handles strings, raw strings, char literals, comments)."""
    src = read(rel)
    if not src:
        return
    i, n = 0, len(src)
    stack: list[tuple[str, int]] = []
    line = 1
    pairs = {"(": ")", "[": "]", "{": "}"}
    closing = {")": "(", "]": "[", "}": "{"}
    while i < n:
        ch = src[i]
        if ch == "\n":
            line += 1
            i += 1
            continue
        if ch == "/" and i + 1 < n and src[i + 1] == "/":
            j = src.find("\n", i)
            i = n if j == -1 else j
            continue
        if ch == "/" and i + 1 < n and src[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if src[i] == "\n":
                    line += 1
                if src[i : i + 2] == "/*":
                    depth += 1
                    i += 2
                elif src[i : i + 2] == "*/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            continue
        # Raw strings r#"..."# or br#"..."#
        if (ch == "r" or (ch == "b" and i + 1 < n and src[i + 1] == "r")) and i + 1 < n:
            j = i + (2 if ch == "b" else 1)
            hashes = 0
            while j < n and src[j] == "#":
                hashes += 1
                j += 1
            if j < n and src[j] == '"':
                end_marker = '"' + ("#" * hashes)
                k = src.find(end_marker, j + 1)
                if k == -1:
                    FAILS.append(f"{rel}:{line}: unterminated raw string")
                    return
                line += src[j:k].count("\n")
                i = k + len(end_marker)
                continue
        if ch == '"':
            i += 1
            while i < n:
                if src[i] == "\\":
                    i += 2
                    continue
                if src[i] == "\n":
                    line += 1
                if src[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        # Char literal vs lifetime: 'a' or '\n' or '\u{...}'
        if ch == "'":
            if i + 2 < n and src[i + 1] == "\\":
                k = i + 2
                while k < n and src[k] != "'" and src[k] != "\n":
                    k += 1
                if k < n and src[k] == "'":
                    i = k + 1
                    continue
            elif i + 2 < n and src[i + 2] == "'":
                i += 3
                continue
            i += 1
            continue
        if ch in pairs:
            stack.append((ch, line))
        elif ch in closing:
            if not stack or stack[-1][0] != closing[ch]:
                FAILS.append(f"{rel}:{line}: unexpected '{ch}'")
                return
            stack.pop()
        i += 1
    if stack:
        op, ln = stack[-1]
        FAILS.append(f"{rel}:{ln}: unclosed '{op}'")


def check_askama_balance(rel: str) -> None:
    src = read(rel)
    if not src:
        return
    opens = len(re.findall(r"\{%-?\s*if\b", src))
    closes = len(re.findall(r"\{%-?\s*endif\b", src))
    check(opens == closes, f"{rel}: Askama if/endif mismatch ({opens} vs {closes})")
    f_opens = len(re.findall(r"\{%-?\s*for\b", src))
    f_closes = len(re.findall(r"\{%-?\s*endfor\b", src))
    check(f_opens == f_closes, f"{rel}: Askama for/endfor mismatch ({f_opens} vs {f_closes})")
    b_opens = len(re.findall(r"\{%-?\s*block\b", src))
    b_closes = len(re.findall(r"\{%-?\s*endblock\b", src))
    check(b_opens == b_closes, f"{rel}: Askama block/endblock mismatch ({b_opens} vs {b_closes})")


def main() -> int:
    # 1. PG19 Migration 188 checks
    mig = read("migrations/20261226000207_newsletter_digest_engine_v39.sql")
    for token in [
        "SET LOCAL lock_timeout = '5s'",
        "CREATE TABLE IF NOT EXISTS newsletter_settings",
        "CREATE TABLE IF NOT EXISTS newsletter_subscriptions",
        "CREATE TABLE IF NOT EXISTS newsletter_issues",
        "CREATE TABLE IF NOT EXISTS newsletter_deliveries",
        "idx_nl_subs_active_topics_cov",
        "INCLUDE (",
        "idx_nl_issues_weekly_once",
        "idx_nl_deliveries_claim",
        "CREATE OR REPLACE FUNCTION newsletter_recommend_modules",
        "WITH RECURSIVE",
        "favorite_pairs",
        "customer_stores",
        "module_compatibility_evidence",
        "NOT m.is_demo",
        "pg_notify(\n        'miro_newsletter_live'",
        "trg_clear_anonymized_newsletter",
    ]:
        check(token in mig, f"migration 188 missing: {token}")

    # 2. Mail service: RFC 8058 headers + isolated NEWSLETTER_SMTP transport
    mail_rs = read("crates/app/src/services/mail.rs")
    for token in [
        "List-Unsubscribe",
        "List-Unsubscribe-Post",
        "List-Unsubscribe=One-Click",
        "NEWSLETTER_SMTP_HOST",
        "NEWSLETTER_FROM",
        "pub async fn send_newsletter_confirm",
        "pub async fn send_newsletter_issue_email",
        "newsletter_headers_implement_rfc8058_one_click",
    ]:
        check(token in mail_rs, f"services/mail.rs missing: {token}")

    # 3. Cache & ChatHub real-time bus
    cache_rs = read("crates/app/src/services/cache.rs")
    for token in [
        "newsletter_epoch",
        "newsletter_throttle",
        "allow_newsletter_confirm_send",
        "invalidate_newsletter",
        '"newsletter"',
    ]:
        check(token in cache_rs, f"services/cache.rs missing: {token}")

    chat_rs = read("crates/app/src/services/chat_hub.rs")
    for token in [
        "pub enum NewsletterEvent",
        "subscribe_newsletter_admin",
        "publish_newsletter_admin",
    ]:
        check(token in chat_rs, f"services/chat_hub.rs missing: {token}")

    # 4. Newsletter service: Moka L1 + try_join! + SKIP LOCKED + PG LISTEN/NOTIFY
    nl_svc = read("crates/app/src/services/newsletter.rs")
    for token in [
        "load_settings_cached",
        "load_stats_cached",
        "tokio::try_join!",
        "newsletter_recommend_modules",
        "FOR UPDATE OF d SKIP LOCKED",
        "miro_newsletter_live",
        "PgListener::connect",
        "render_issue_email",
        "pub async fn worker",
        "pub async fn live_listener",
    ]:
        check(token in nl_svc, f"services/newsletter.rs missing: {token}")

    # 5. Routes: Public, RFC 8058 POST (no Origin guard!), Account, Admin SSE + HTMX 4
    nl_routes = read("crates/app/src/routes/newsletter.rs")
    for token in [
        "pub async fn subscribe",
        "pub async fn me_bar",
        "pub async fn confirm",
        "pub async fn unsubscribe_page",
        "pub async fn unsubscribe_one_click",
        "pub async fn save_account_prefs",
        "pub async fn admin_desk",
        "pub async fn admin_stream",
        "pub async fn admin_save_settings",
        "pub async fn admin_compose",
        "pub async fn admin_test_issue",
        "pub async fn admin_send_issue",
        "pub async fn admin_cancel_issue",
        "pub async fn admin_subscriber_status",
        "x-accel-buffering",
        "newsletterToast",
    ]:
        check(token in nl_routes, f"routes/newsletter.rs missing: {token}")
    # Ensure admin_desk / admin_stream don't block browsing with step-up management()
    check("admin_access::management" not in nl_routes, "routes/newsletter.rs must not require step-up management() on newsletter views")
    # Ensure RFC 8058 POST handler does NOT call require_same_origin
    m_rfc = re.search(r"pub async fn unsubscribe_one_click\([\s\S]*?\n\}", nl_routes)
    check(bool(m_rfc), "unsubscribe_one_click function block not found")
    if m_rfc:
        check(
            "require_same_origin" not in m_rfc.group(0),
            "RFC 8058 unsubscribe_one_click MUST NOT call require_same_origin (mail clients send POST without browser Origin)",
        )

    routes_mod = read("crates/app/src/routes/mod.rs")
    for route_path in [
        '"/newsletter/subscribe"',
        '"/newsletter/me-bar"',
        '"/newsletter/confirm/{token}"',
        '"/unsubscribe/newsletter/{token}"',
        '"/account/notifications/newsletter"',
        '"/admin/newsletter"',
        '"/admin/newsletter/stream"',
        '"/admin/newsletter/settings"',
        '"/admin/newsletter/compose"',
    ]:
        check(route_path in routes_mod, f"routes/mod.rs missing route: {route_path}")

    main_rs = read("crates/app/src/main.rs")
    for token in [
        "services::newsletter::worker",
        "services::newsletter::live_listener",
        "services::newsletter::load_settings_cached",
    ]:
        check(token in main_rs, f"main.rs missing wiring: {token}")

    admin_rs = read("crates/app/src/routes/admin.rs")
    check('"/admin/newsletter": pending_newsletter' in admin_rs, "routes/admin.rs missing /admin/newsletter nav_counts badge")

    admin_nav = read("crates/templates/src/admin_nav.rs")
    check('"/admin/newsletter"' in admin_nav, "admin_nav.rs missing /admin/newsletter sidebar link")

    # 6. Contextual placements («подсадки») + HTMX 4 outerMorph + SSE JS
    blog_art = read("crates/templates/templates/blog_article.html")
    check('hx-get="/newsletter/me-bar' in blog_art, "blog_article.html missing cache-safe /newsletter/me-bar hydration")
    check('action="/newsletter/subscribe"' in blog_art, "blog_article.html missing newsletter subscribe form")
    check('name="website"' in blog_art and "152-ФЗ / 38-ФЗ" in blog_art,
          "blog_article.html must have anti-bot honeypot and explicit 152-ФЗ / 38-ФЗ Double Opt-In notice")

    blog_idx = read("crates/templates/templates/blog.html")
    check('action="/newsletter/subscribe"' in blog_idx, "blog.html missing newsletter subscribe bar")

    news_tpl = read("crates/templates/templates/news.html")
    check('action="/newsletter/subscribe"' in news_tpl, "news.html missing newsletter subscribe bar")

    base_tpl = read("crates/templates/templates/base.html")
    check('action="/newsletter/subscribe"' in base_tpl, "base.html missing footer newsletter subscribe form")

    cust_notif = read("crates/templates/templates/customer_notifications.html")
    check('id="newsletter-prefs"' in cust_notif and 'action="/account/notifications/newsletter"' in cust_notif,
          "customer_notifications.html missing #newsletter-prefs management card")

    seller_notif = read("crates/templates/templates/seller_notifications.html")
    check("/account/notifications#newsletter-prefs" in seller_notif, "seller_notifications.html missing link to #newsletter-prefs")

    desk_js = read("crates/templates/static/js/newsletter-desk.js")
    check("EventSource" in desk_js and "outerMorph" in desk_js, "newsletter-desk.js missing EventSource + HTMX 4 outerMorph")
    check("setInterval" not in desk_js and "location.reload" not in desk_js, "newsletter-desk.js must not poll via setInterval or location.reload")

    # Verify JS syntax with node --check
    res = subprocess.run(
        ["node", "--check", str(ROOT / "crates/templates/static/js/newsletter-desk.js")],
        capture_output=True,
        text=True,
    )
    check(res.returncode == 0, f"newsletter-desk.js syntax error: {res.stderr.strip()}")

    # 7. Docs & AGENTS.md + .env.example
    doc = read("docs/agents/18-newsletter-digest-engine.md")
    for token in ["RFC 8058", "152-ФЗ", "newsletter_recommend_modules", "miro_newsletter_live", "/admin/newsletter"]:
        check(token in doc, f"docs/agents/18-newsletter-digest-engine.md missing: {token}")
    agents = read("AGENTS.md")
    check("18-newsletter-digest-engine.md" in agents, "AGENTS.md missing link to 18-newsletter-digest-engine.md")
    env_ex = read(".env.example")
    check("NEWSLETTER_SMTP_HOST" in env_ex, ".env.example missing NEWSLETTER_SMTP_HOST")

    # 8. Rust delimiter balance + Askama balance + zero forbidden terms
    rust_files = [
        "crates/app/src/services/newsletter.rs",
        "crates/app/src/routes/newsletter.rs",
        "crates/app/src/services/mail.rs",
        "crates/app/src/services/cache.rs",
        "crates/app/src/services/chat_hub.rs",
        "crates/app/src/routes/mod.rs",
        "crates/app/src/routes/admin.rs",
        "crates/app/src/routes/pwa_push.rs",
        "crates/app/src/main.rs",
        "crates/templates/src/newsletter.rs",
        "crates/templates/src/lib.rs",
        "crates/templates/src/pwa_push.rs",
        "crates/templates/src/admin_nav.rs",
    ]
    for rf in rust_files:
        check_rust_delimiters(rf)

    tpl_files = [
        "crates/templates/templates/admin_newsletter.html",
        "crates/templates/templates/admin_newsletter_live.html",
        "crates/templates/templates/newsletter_preferences.html",
        "crates/templates/templates/newsletter_subscribe_result.html",
        "crates/templates/templates/customer_notifications.html",
        "crates/templates/templates/seller_notifications.html",
        "crates/templates/templates/blog_article.html",
        "crates/templates/templates/blog.html",
        "crates/templates/templates/news.html",
        "crates/templates/templates/base.html",
    ]
    for tf in tpl_files:
        check_askama_balance(tf)

    forbidden = re.compile(r"(esc" + r"row|эск" + r"роу)", re.I)
    for rel in [
        "migrations/20261226000207_newsletter_digest_engine_v39.sql",
        "crates/app/src/services/newsletter.rs",
        "crates/app/src/routes/newsletter.rs",
        "crates/templates/src/newsletter.rs",
        "docs/agents/18-newsletter-digest-engine.md",
    ] + tpl_files:
        txt = read(rel)
        check(not forbidden.search(txt), f"forbidden payment term found in {rel}")

    if FAILS:
        print(f"RELEASE GATE v39 FAILED ({len(FAILS)} issues):")
        for f in FAILS:
            print(f"  - {f}")
        return 1

    print("RELEASE GATE v39 PASSED (all PG19 graph/index, RFC 8058, 152-FZ, HTMX 4, SSE, Moka L1, Rust/Askama/JS checks OK)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
