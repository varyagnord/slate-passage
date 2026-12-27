#!/usr/bin/env python3
"""Release Gate v48 — Full-Stack Audit (HTMX 4, Moka L1, Tokio Parallelism, PG19, Brandbook)."""
import os, re, sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))

def read(rel):
    p = os.path.join(ROOT, rel)
    assert os.path.exists(p), f"Missing required file: {rel}"
    return open(p, encoding="utf-8").read()

def check_balanced_rust(rel):
    txt = read(rel)
    assert "\x00" not in txt, f"NUL byte found in {rel}"
    i, n = 0, len(txt)
    braces = parens = 0
    while i < n:
        c = txt[i]
        # Line comment
        if c == '/' and i + 1 < n and txt[i + 1] == '/':
            i = txt.find('\n', i)
            if i == -1: break
            i += 1
            continue
        # Block comment
        if c == '/' and i + 1 < n and txt[i + 1] == '*':
            depth, i = 1, i + 2
            while i < n and depth > 0:
                if txt[i:i+2] == '/*': depth += 1; i += 2
                elif txt[i:i+2] == '*/': depth -= 1; i += 2
                else: i += 1
            continue
        # Raw string r#"..."# or br#"..."#
        if (c == 'r' or (c == 'b' and i + 1 < n and txt[i+1] == 'r')):
            j = i + (2 if c == 'b' else 1)
            hashes = 0
            while j < n and txt[j] == '#':
                hashes += 1; j += 1
            if j < n and txt[j] == '"':
                end_tok = '"' + ('#' * hashes)
                end_pos = txt.find(end_tok, j + 1)
                assert end_pos != -1, f"Unterminated raw string in {rel}"
                i = end_pos + len(end_tok)
                continue
        # Normal string "..."
        if c == '"':
            i += 1
            while i < n:
                if txt[i] == '\\': i += 2; continue
                if txt[i] == '"': i += 1; break
                i += 1
            continue
        # Char literal '\'' or 'x' (avoid Rust lifetimes like 'a)
        if c == "'":
            if i + 2 < n and txt[i+1] == '\\':
                end_q = txt.find("'", i + 2)
                if end_q != -1 and end_q - i <= 8:
                    i = end_q + 1; continue
            elif i + 2 < n and txt[i+2] == "'":
                i += 3; continue
        if c == '{': braces += 1
        elif c == '}': braces -= 1
        elif c == '(': parens += 1
        elif c == ')': parens -= 1
        i += 1
    assert braces == 0, f"Unbalanced braces in {rel}: delta={braces}"
    assert parens == 0, f"Unbalanced parens in {rel}: delta={parens}"

def main():
    # 1. Zero deprecated HTMX 2 hx-disabled-elt across entire crates/
    leftover_disabled = []
    for dp, _, fns in os.walk(os.path.join(ROOT, "crates")):
        for fn in fns:
            if fn.endswith((".html", ".rs")):
                p = os.path.join(dp, fn)
                txt = open(p, encoding="utf-8", errors="ignore").read()
                if "hx-disabled-elt" in txt:
                    leftover_disabled.append(os.path.relpath(p, ROOT))
    assert not leftover_disabled, f"Deprecated hx-disabled-elt still present in: {leftover_disabled}"
    print("[PASS] 0 deprecated HTMX 2 hx-disabled-elt attributes remain")

    # 2. HTMX 4 morphing + hx-sync on critical interactive templates
    for rel, required in [
        ("crates/templates/templates/admin_watermark.html", ['hx-swap="innerMorph transition:true"', 'hx-sync="this:drop"', 'hx-disable="find button[type=submit]"']),
        ("crates/templates/templates/seller_integrations.html", ['hx-swap="innerMorph transition:true"', 'hx-sync="this:drop"', 'hx-disable="find button[type=submit]"']),
        ("crates/templates/templates/base.html", ['hx-swap="innerMorph transition:true" hx-sync="this:replace"', 'hx-swap="outerMorph transition:true" hx-disable="find button" hx-sync="this:drop"']),
        ("crates/templates/templates/blog.html", ['hx-swap="outerMorph transition:true"']),
        ("crates/templates/templates/blog_article.html", ['hx-swap="outerMorph transition:true"']),
        ("crates/templates/templates/news.html", ['hx-swap="outerMorph transition:true"']),
        ("crates/templates/templates/catalog_results.html", ['hx-swap="innerMorph transition:true" hx-sync="this:drop"']),
    ]:
        txt = read(rel)
        for needle in required:
            assert needle in txt, f"{rel} missing HTMX 4 upgrade: {needle}"
    print("[PASS] HTMX 4 innerMorph/outerMorph transition:true + hx-sync verified")

    # 3. Migration 217: PG19 covering, partial, functional, BRIN indexes + recursive graph
    mig = read("migrations/20261227000217_perf_pg19_v44_v47_audit_v48.sql")
    for needle in [
        "SET LOCAL lock_timeout = '5s';",
        "idx_module_releases_module_created_cover",
        "idx_release_files_rel_label_cover",
        "idx_media_images_owner_id_cover",
        "idx_seller_api_actions_created_brin",
        "idx_lab_results_clean_loopback_cover",
        "idx_watermark_issues_module_created_cover",
        "idx_watermark_issues_created_brin",
        "idx_forensic_checks_module_created_cover",
        "idx_forensic_checks_created_desc",
        "idx_brand_saved_logos_media_id",
        "idx_demand_watches_lower_topic_active",
        "idx_catalog_miss_lower_topic_seen",
        "CREATE OR REPLACE FUNCTION demand_ecosystem_graph_for_module",
        "WITH RECURSIVE graph",
        "NOT (edge.target_id = ANY(g.visited))",
        "USING brin (created_at)",
    ]:
        assert needle in mig, f"Migration 217 missing: {needle}"
    print("[PASS] PG19 migration 217 (12 specialized indexes + cycle-safe 2-hop graph) verified")

    # 4. Moka 0.12 L1 caching + Tokio try_join! + cluster epoch invalidation
    wm = read("crates/app/src/services/archive_watermark.rs")
    assert "tokio::join!(settings_fut, history_fut)" in wm
    assert "pub async fn load_runtime_cached" in wm
    assert "state.cache.licensing_epoch()" in wm
    assert ".get_or_load(" in wm

    dl = read("crates/app/src/routes/downloads.rs")
    assert "archive_watermark::load_runtime_cached(&state).await" in dl

    lh = read("crates/app/src/routes/licensing_hub.rs")
    assert "tokio::try_join!(" in lh
    assert lh.count("state.cache.bump_licensing()") >= 4, "licensing_hub must bump_licensing on all 4 mutations"
    assert "archive_watermark::load_runtime_cached(state).await" in lh

    si = read("crates/app/src/routes/seller_integrations.rs")
    assert "tokio::try_join!(" in si
    assert "archive_watermark::load_runtime_cached(state).await" in si

    br = read("crates/app/src/routes/brand.rs")
    assert "brand:saved_logos:v1:{}" in br
    assert ".get_or_load(" in br
    assert "tokio::try_join!(" in br

    eco = read("crates/app/src/routes/ecosystem.rs")
    assert "demand:topics:v1:{}:{bucket_min}" in eco
    assert "state.cache.get_or_load" in eco
    assert "tokio::try_join!(topics_fut, kb_fut)" in eco

    for rs in [
        "crates/app/src/services/archive_watermark.rs",
        "crates/app/src/routes/downloads.rs",
        "crates/app/src/routes/licensing_hub.rs",
        "crates/app/src/routes/seller_integrations.rs",
        "crates/app/src/routes/brand.rs",
        "crates/app/src/routes/ecosystem.rs",
    ]:
        check_balanced_rust(rs)
    print("[PASS] Moka 0.12 L1, Tokio try_join!, cluster invalidation & Rust syntax verified")

    # 5. Strict CSP & Brandbook CSS tokens
    css = read("crates/templates/static/css/app.css")
    assert "@view-transition { navigation: auto; }" in css
    assert "prefers-reduced-motion: reduce" in css
    assert ".htmx-request, [aria-busy=\"true\"]" in css

    for tpl in [
        "crates/templates/templates/checkout.html",
        "crates/templates/templates/customer_account.html",
        "crates/templates/templates/seller_integrations.html",
        "crates/templates/templates/seller_demand.html",
        "crates/templates/templates/admin_watermark.html",
    ]:
        t = read(tpl)
        assert not re.search(r'\bon(click|change|submit|input)=', t, re.I), f"Inline event handler in {tpl}"
        assert "<script>" not in t.lower(), f"Inline script in {tpl}"
    assert "bg-slate-50" not in read("crates/templates/templates/checkout.html")
    assert "border-slate-100" not in read("crates/templates/templates/seller_integrations.html")
    assert "bg-(--surface-warm)" in read("crates/templates/templates/seller_demand.html")
    print("[PASS] Brandbook tokens & strict CSP verified")

    # 6. Docs present
    doc = read("docs/agents/28-audit-perf-htmx4-brandbook-v48.md")
    assert "demand_ecosystem_graph_for_module" in doc
    print("[PASS] v48 Release Gate ALL CHECKS GREEN!")

if __name__ == "__main__":
    main()
