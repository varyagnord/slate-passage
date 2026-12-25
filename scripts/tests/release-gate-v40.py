#!/usr/bin/env python3
"""Release Gate v40 — Maturity Suite (B2B Invoices, Studio Partner, Promos & Bundles,
SLA Tickets, OCMOD/PHP Release Control, Health/Read-Only/Alerts, Audit Log & Backup Drill)."""
from __future__ import annotations

import importlib.util
import re
import subprocess
import sys
import tempfile
import zipfile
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
                if src[i : i + 2] == "/*":
                    depth += 1
                    i += 2
                elif src[i : i + 2] == "*/":
                    depth -= 1
                    i += 2
                else:
                    i += 1
            continue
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
    for kw_open, kw_close in [("if", "endif"), ("for", "endfor"), ("block", "endblock")]:
        o = len(re.findall(rf"\{{%-?\s*{kw_open}\b", src))
        c = len(re.findall(rf"\{{%-?\s*{kw_close}\b", src))
        check(o == c, f"{rel}: Askama {kw_open}/{kw_close} mismatch ({o} vs {c})")


def test_ocmod_scanner() -> None:
    mod_path = ROOT / "scripts/release-check-ocmod.py"
    spec = importlib.util.spec_from_file_location("ocmod_check", mod_path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)

    with tempfile.TemporaryDirectory() as td:
        good_zip = Path(td) / "good.zip"
        with zipfile.ZipFile(good_zip, "w") as zf:
            zf.writestr("install.xml", "<modification><name>Clean</name></modification>")
            zf.writestr("upload/catalog/model/foo.php", "<?php class ModelFoo { public function bar(): int { return 1; } }")
        r_good = mod.scan_archive(good_zip)
        check(r_good["status"] == "ok", f"expected good zip ok, got {r_good}")
        check("8.3" in r_good["php_compat"], "expected PHP 8.3 compat on clean archive")

        bad_zip = Path(td) / "risky.zip"
        with zipfile.ZipFile(bad_zip, "w") as zf:
            zf.writestr("install.xml", "<!DOCTYPE foo><modification/>")
            zf.writestr("upload/evil.php", "<?php eval($_POST['x']); create_function('','');")
        r_bad = mod.scan_archive(bad_zip)
        check(r_bad["status"] == "error", f"expected risky zip error, got {r_bad}")
        codes = {f["code"] for f in r_bad["findings"]}
        check("ocmod_dtd" in codes and "eval_call" in codes and "php8_compat" in codes,
              f"missing expected findings: {codes}")


def main() -> int:
    # 1. Migration 189
    mig = read("migrations/20261225000189_maturity_suite_v40.sql")
    for tok in [
        "SET LOCAL lock_timeout = '5s'",
        "CREATE TABLE IF NOT EXISTS b2b_invoices",
        "CREATE TABLE IF NOT EXISTS studio_partner_profiles",
        "CREATE TABLE IF NOT EXISTS studio_partner_ledger",
        "CREATE TABLE IF NOT EXISTS platform_promo_codes",
        "CREATE TABLE IF NOT EXISTS module_bundles",
        "CREATE TABLE IF NOT EXISTS order_support_tickets",
        "CREATE TABLE IF NOT EXISTS order_support_messages",
        "CREATE OR REPLACE FUNCTION seller_avg_response_minutes",
        "CREATE TABLE IF NOT EXISTS module_release_buyer_alerts",
        "CREATE TABLE IF NOT EXISTS staff_audit_events",
        "CREATE TABLE IF NOT EXISTS ops_alert_state",
        "CREATE TABLE IF NOT EXISTS ops_backup_restore_checks",
        "miro_ops_live",
        "trg_clear_anonymized_v40",
        "read_only_maintenance_enabled",
    ]:
        check(tok in mig, f"migration 189 missing: {tok}")

    # 2. Services & security invariants
    ops_rs = read("crates/app/src/services/ops.rs")
    for tok in ["pub fn csv_safe", "pub async fn record_audit", "pub async fn maintenance_guard", "miro_ops_live", "pub async fn worker"]:
        check(tok in ops_rs, f"services/ops.rs missing: {tok}")

    cp_rs = read("crates/app/src/services/commerce_plus.rs")
    for tok in ["pub fn validate_inn", "pub fn bundle_pricing_kopecks", "pub fn render_minimal_invoice_pdf", "pub async fn auto_match_bank_payment", "pub fn escape_html"]:
        check(tok in cp_rs, f"services/commerce_plus.rs missing: {tok}")

    sla_rs = read("crates/app/src/services/support_sla.rs")
    check("auto_escalate_overdue" in sla_rs and "format_response_time" in sla_rs, "services/support_sla.rs incomplete")

    mr_rs = read("crates/app/src/routes/maturity_v40.rs")
    for tok in [
        "pub async fn public_status",
        "pub async fn bundles_index",
        "pub async fn quote_promo",
        "pub async fn account_b2b_invoices",
        "pub async fn create_b2b_invoice",
        "pub async fn print_b2b_invoice",
        "pub async fn download_b2b_invoice_pdf",
        "pub async fn account_tickets",
        "pub async fn account_updates",
        "pub async fn connector_updates_json",
        "pub async fn seller_partner",
        "pub async fn seller_promos",
        "pub async fn seller_tickets",
        "pub async fn seller_releases",
        "pub async fn notify_release_buyers",
        "pub async fn admin_ops",
        "pub async fn admin_ops_stream",
        "pub async fn admin_toggle_maintenance",
        "pub async fn admin_b2b",
        "pub async fn admin_b2b_match",
        "pub async fn admin_promos",
        "pub async fn admin_tickets",
        "pub async fn admin_audit",
        "pub async fn admin_audit_csv",
        "ops::csv_safe",
        "commerce_plus::escape_html",
        "if !admin.fresh",
    ]:
        check(tok in mr_rs, f"routes/maturity_v40.rs missing: {tok}")

    # 3. Wiring checks
    routes_mod = read("crates/app/src/routes/mod.rs")
    for p in ['"/status"', '"/bundles"', '"/api/v1/promos/quote"', '"/account/b2b-invoices"', '"/account/tickets"', '"/account/updates"', '"/seller/partner"', '"/seller/promos"', '"/seller/tickets"', '"/seller/releases"', '"/admin/ops"', '"/admin/ops/stream"', '"/admin/b2b"', '"/admin/promos"', '"/admin/tickets"', '"/admin/audit"', "maintenance_guard"]:
        check(p in routes_mod, f"routes/mod.rs missing: {p}")

    admin_nav = read("crates/templates/src/admin_nav.rs")
    for p in ['"/admin/ops"', '"/admin/b2b"', '"/admin/promos"', '"/admin/tickets"', '"/admin/audit"']:
        check(p in admin_nav, f"admin_nav.rs missing: {p}")

    admin_rs = read("crates/app/src/routes/admin.rs")
    check('"/admin/tickets": overdue_tickets' in admin_rs and '"/admin/b2b": open_b2b' in admin_rs, "routes/admin.rs missing live badges")

    main_rs = read("crates/app/src/main.rs")
    check("services::ops::worker" in main_rs and "services::ops::live_listener" in main_rs, "main.rs missing ops workers")

    # 4. Syntax checks: JS, Bash, Python unit test
    js_res = subprocess.run(["node", "--check", str(ROOT / "crates/templates/static/js/ops-desk.js")], capture_output=True, text=True)
    check(js_res.returncode == 0, f"ops-desk.js syntax error: {js_res.stderr}")

    sh_res = subprocess.run(["bash", "-n", str(ROOT / "scripts/backup-restore-check.sh")], capture_output=True, text=True)
    check(sh_res.returncode == 0, f"backup-restore-check.sh syntax error: {sh_res.stderr}")

    test_ocmod_scanner()

    # 5. Rust delimiter balance
    for rf in [
        "crates/app/src/services/site_flags.rs",
        "crates/app/src/services/cache.rs",
        "crates/app/src/services/chat_hub.rs",
        "crates/app/src/services/ops.rs",
        "crates/app/src/services/commerce_plus.rs",
        "crates/app/src/services/support_sla.rs",
        "crates/app/src/services/mod.rs",
        "crates/app/src/routes/maturity_v40.rs",
        "crates/app/src/routes/mod.rs",
        "crates/app/src/routes/admin.rs",
        "crates/app/src/main.rs",
        "crates/templates/src/maturity_v40.rs",
        "crates/templates/src/lib.rs",
        "crates/templates/src/admin_nav.rs",
    ]:
        check_rust_delimiters(rf)

    # 6. Askama balance across all new & touched templates
    tpls = [
        "crates/templates/templates/public_status.html",
        "crates/templates/templates/bundles_index.html",
        "crates/templates/templates/account_b2b_invoices.html",
        "crates/templates/templates/account_tickets.html",
        "crates/templates/templates/ticket_thread.html",
        "crates/templates/templates/account_updates.html",
        "crates/templates/templates/seller_partner.html",
        "crates/templates/templates/seller_promos.html",
        "crates/templates/templates/seller_tickets.html",
        "crates/templates/templates/seller_releases.html",
        "crates/templates/templates/admin_ops.html",
        "crates/templates/templates/admin_b2b.html",
        "crates/templates/templates/admin_promos.html",
        "crates/templates/templates/admin_tickets.html",
        "crates/templates/templates/admin_audit.html",
        "crates/templates/templates/base.html",
        "crates/templates/templates/customer_account.html",
        "crates/templates/templates/seller_modules.html",
    ]
    for tf in tpls:
        check_askama_balance(tf)

    # 7. Docs & hygiene
    doc = read("docs/agents/19-maturity-suite-v40.md")
    check("b2b_invoices" in doc and "order_support_tickets" in doc and "staff_audit_events" in doc, "docs/agents/19-maturity-suite-v40.md incomplete")
    check("19-maturity-suite-v40.md" in read("AGENTS.md"), "AGENTS.md missing link to 19-maturity-suite-v40.md")

    forbidden = re.compile(r"(esc" + r"row|эск" + r"роу)", re.I)
    for rel in [
        "migrations/20261225000189_maturity_suite_v40.sql",
        "crates/app/src/services/ops.rs",
        "crates/app/src/services/commerce_plus.rs",
        "crates/app/src/services/support_sla.rs",
        "crates/app/src/routes/maturity_v40.rs",
        "docs/agents/19-maturity-suite-v40.md",
    ] + tpls:
        check(not forbidden.search(read(rel)), f"forbidden term in {rel}")

    if FAILS:
        print(f"RELEASE GATE v40 FAILED ({len(FAILS)} issues):")
        for f in FAILS:
            print("  -", f)
        return 1

    print("RELEASE GATE v40 PASSED (B2B, Partner, Promos/Bundles, SLA Tickets, OCMOD Scanner Unit Tests, Ops/SSE/Read-Only, Audit Log, Backup Drill, Rust/Askama/JS/Bash OK)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
