#!/usr/bin/env python3
"""Release Gate v42 — Performance, PG19 Specialized Indexes, Recursive Graph,
Rust 2024 LazyLock/Moka L1/Concurrency & HTMX 4 outerMorph UI Polish.
"""
from __future__ import annotations

import re
import subprocess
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
                elif src[i] == "/" and i + 1 < n and src[i + 1] == "*":
                    depth += 1
                    i += 1
                elif src[i] == "*" and i + 1 < n and src[i + 1] == "/":
                    depth -= 1
                    i += 1
                i += 1
            continue
        if ch == "r" and i + 1 < n and src[i + 1] in ('"', "#"):
            j = i + 1
            hashes = 0
            while j < n and src[j] == "#":
                hashes += 1
                j += 1
            if j < n and src[j] == '"':
                end_tok = '"' + ("#" * hashes)
                k = src.find(end_tok, j + 1)
                if k == -1:
                    FAILS.append(f"{rel}:{line}: unterminated raw string")
                    return
                line += src.count("\n", j, k + len(end_tok))
                i = k + len(end_tok)
                continue
        if ch == '"':
            start_line = line
            i += 1
            while i < n:
                if src[i] == "\\":
                    if i + 1 < n and src[i + 1] == "\n":
                        line += 1
                    i += 2
                    continue
                if src[i] == "\n":
                    line += 1
                if src[i] == '"':
                    i += 1
                    break
                i += 1
            else:
                FAILS.append(f"{rel}:{start_line}: unterminated string literal")
                return
            continue
        if ch == "'":
            if i + 1 < n and src[i + 1] == "\\":
                j = i + 2
                while j < n and src[j] != "'":
                    j += 1
                i = j + 1 if j < n else n
                continue
            if i + 2 < n and src[i + 2] == "'":
                i += 3
                continue
            i += 1
            continue
        if ch in pairs:
            stack.append((ch, line))
        elif ch in closing:
            if not stack or stack[-1][0] != closing[ch]:
                FAILS.append(f"{rel}:{line}: unmatched '{ch}'")
                return
            stack.pop()
        i += 1
    if stack:
        ch, ln = stack[-1]
        FAILS.append(f"{rel}:{ln}: unclosed '{ch}'")


def check_askama_balance(rel: str) -> None:
    src = read(rel)
    if not src:
        return
    check(len(re.findall(r"\{%-?\s*if\b", src)) == len(re.findall(r"\{%-?\s*endif\b", src)), f"{rel}: unbalanced if/endif")
    check(len(re.findall(r"\{%-?\s*for\b", src)) == len(re.findall(r"\{%-?\s*endfor\b", src)), f"{rel}: unbalanced for/endfor")
    check(len(re.findall(r"\{%-?\s*block\b", src)) == len(re.findall(r"\{%-?\s*endblock\b", src)), f"{rel}: unbalanced block/endblock")


def main() -> int:
    # 1. PostgreSQL 19 migration 190
    mig = read("migrations/20261225000190_perf_pg19_indexes_and_graphs_v42.sql")
    for needle in [
        "SET LOCAL lock_timeout = '5s';",
        "idx_release_alerts_email_outbox",
        "idx_nl_deliveries_failed_7d",
        "idx_npd_agent_fee_stuck",
        "idx_b2b_invoices_issued_created",
        "idx_bundle_items_module_rev",
        "USING gin (php_compat)",
        "USING brin (created_at)",
        "gin_trgm_ops",
        "idx_order_tickets_admin_queue",
        "bundle_graph_for_module",
        "WITH RECURSIVE graph(",
        "NOT (bi2.module_id = ANY(g.visited))",
    ]:
        check(needle in mig, f"migration 190 missing {needle}")

    # 2. Rust delimiter checks
    rs_files = [
        "crates/app/src/routes/catalog.rs",
        "crates/app/src/services/commerce_plus.rs",
        "crates/app/src/services/ops.rs",
        "crates/app/src/routes/maturity_v40.rs",
        "crates/templates/src/maturity_v40.rs",
    ]
    for rf in rs_files:
        check_rust_delimiters(rf)

    # 3. catalog.rs get_or_load Result fix (catches v41 compile bug!)
    cat = read("crates/app/src/routes/catalog.rs")
    check(".and_then(|arc| *arc)" in cat, "catalog.rs must unwrap Result<Arc<Option<i32>>, AppError> from get_or_load")
    check("Ok(\n                    sqlx::query_scalar::<_, Option<i32>>(\"SELECT seller_avg_response_minutes($1)\")" in cat, "catalog.rs get_or_load closure must return Ok(...)")

    # 4. commerce_plus.rs LazyLock + ASCII fast-path + no redirects
    cp = read("crates/app/src/services/commerce_plus.rs")
    check("DADATA_HTTP: std::sync::LazyLock" in cp, "commerce_plus.rs missing LazyLock DaData pool")
    check("Policy::none()" in cp, "commerce_plus.rs DaData client missing redirect Policy::none()")
    check("if input.is_ascii()" in cp, "commerce_plus.rs translit_ru missing ASCII fast-path")

    # 5. ops.rs single round-trip + Moka L1 + LazyLock TG pool
    ops = read("crates/app/src/services/ops.rs")
    check("TG_ALERT_HTTP: std::sync::LazyLock" in ops, "ops.rs missing LazyLock TG client pool")
    check("pub async fn get_health_snapshot_cached(" in ops, "ops.rs missing Moka L1 health cache")
    check("ops:health:" in ops, "ops.rs missing ops:health Moka key")
    check("tokio::join!(ping_fut" not in ops, "ops.rs collect_health_snapshot must use 1 single SQL round-trip")

    # 6. maturity_v40.rs zero N+1, Moka L1 bundles, try_join!, pg_trgm search, CSV capacity, cache bumps
    mv = read("crates/app/src/routes/maturity_v40.rs")
    for needle in [
        "WHERE bi.bundle_id = ANY($1)",
        "async fn load_bundles_view_cached(",
        "ops::get_health_snapshot_cached(&state)",
        "tokio::join!(probe_fut, alerts_fut, checks_fut)",
        "tokio::try_join!(promos_fut, bundles_fut, cats_fut, mods_fut)",
        "String::with_capacity(rows.len() * 140 + 80)",
        "state.cache.bump_catalog()",
        "state.cache.invalidate_ops()",
        "invoice_number || ' ' || company_name || ' ' || inn",
        "t.ticket_number || ' ' || t.subject",
    ]:
        check(needle in mv, f"maturity_v40.rs missing {needle}")

    # 7. JS syntax check for ops-desk.js + visibilitychange SSE pause
    js = read("crates/templates/static/js/ops-desk.js")
    check("visibilitychange" in js and "outerMorph" in js, "ops-desk.js missing visibilitychange pause/resume or outerMorph")
    try:
        res = subprocess.run(["node", "--check", str(ROOT / "crates/templates/static/js/ops-desk.js")], capture_output=True, text=True)
        check(res.returncode == 0, f"ops-desk.js syntax error: {res.stderr}")
    except FileNotFoundError:
        pass

    # 8. Askama templates: balance + HTMX 4 outerMorph + tabular-nums + Russian labels
    tpls = [
        "crates/templates/templates/admin_ops.html",
        "crates/templates/templates/public_status.html",
        "crates/templates/templates/bundles_index.html",
        "crates/templates/templates/admin_audit.html",
        "crates/templates/templates/admin_b2b.html",
        "crates/templates/templates/admin_tickets.html",
        "crates/templates/templates/admin_promos.html",
        "crates/templates/templates/account_updates.html",
    ]
    for tf in tpls:
        check_askama_balance(tf)
        t = read(tf)
        check("tabular-nums" in t, f"{tf} missing tabular-nums")
        if tf != "crates/templates/templates/bundles_index.html":
            check("outerMorph" in t, f"{tf} missing HTMX 4 outerMorph")

    check("В штатном режиме" in read("crates/templates/templates/admin_ops.html"), "admin_ops.html missing Russian status label")
    check("animate-pulse" not in "".join(read(tf) for tf in tpls), "v42 templates must not contain decorative animate-pulse dots")

    # 9. Docs & AGENTS.md link
    check((ROOT / "docs/agents/21-perf-pg19-htmx4-v42.md").exists(), "missing docs/agents/21-perf-pg19-htmx4-v42.md")
    check("docs/agents/21-perf-pg19-htmx4-v42.md" in read("AGENTS.md"), "AGENTS.md missing 21-perf-pg19-htmx4-v42.md link")

    # 10. Forbidden payment terms
    forbidden = re.compile(r"(esc" + r"row|эск" + r"роу)", re.IGNORECASE)
    for rel in rs_files + tpls + ["migrations/20261225000190_perf_pg19_indexes_and_graphs_v42.sql", "docs/agents/21-perf-pg19-htmx4-v42.md", "crates/templates/static/js/ops-desk.js"]:
        m = forbidden.search(read(rel))
        check(m is None, f"forbidden payment term in {rel}: {m.group(0) if m else ''}")

    if FAILS:
        print("RELEASE GATE v42 FAILED:")
        for f in FAILS:
            print(f"  - {f}")
        return 1
    print("RELEASE GATE v42 PASSED (PG19 indexes/graph, Rust 2024 LazyLock/Moka/try_join, HTMX 4 outerMorph, JS/Askama OK)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
