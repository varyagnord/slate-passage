#!/usr/bin/env python3
"""Release gate v38: 54-FZ / 422-FZ NPD agent-fee KKT receipts + buyer_name & docs."""
from __future__ import annotations

import os
import re
import sys
from pathlib import Path

ROOT = Path(os.environ.get("RELEASE_GATE_BASE_DIR", Path(__file__).resolve().parents[2]))

FAILURES: list[str] = []


def check(cond: bool, msg: str) -> None:
    if not cond:
        FAILURES.append(msg)


def read(rel: str) -> str:
    p = ROOT / rel
    check(p.is_file(), f"Missing file: {rel}")
    return p.read_text(encoding="utf-8") if p.is_file() else ""


def check_rust_delimiters(rel: str) -> None:
    src = read(rel)
    if not src:
        return
    stack: list[tuple[str, int]] = []
    pairs = {"(": ")", "{": "}", "[": "]"}
    closers = {")": "(", "}": "{", "]": "["}
    i, n, line = 0, len(src), 1
    while i < n:
        ch = src[i]
        if ch == "\n":
            line += 1
            i += 1
            continue
        # line comment
        if ch == "/" and i + 1 < n and src[i + 1] == "/":
            nl = src.find("\n", i)
            i = n if nl == -1 else nl
            continue
        # nested block comment
        if ch == "/" and i + 1 < n and src[i + 1] == "*":
            depth = 1
            i += 2
            while i < n and depth > 0:
                if src[i] == "\n":
                    line += 1
                elif src[i : i + 2] == "/*":
                    depth += 1
                    i += 2
                    continue
                elif src[i : i + 2] == "*/":
                    depth -= 1
                    i += 2
                    continue
                i += 1
            continue
        # raw string r#"..."# or br#"..."#
        if ch in ("r", "b"):
            j = i + 1
            if ch == "b" and j < n and src[j] == "r":
                j += 1
            if (ch == "r" or j == i + 2) and j < n and src[j] in ("#", '"'):
                hashes = 0
                while j < n and src[j] == "#":
                    hashes += 1
                    j += 1
                if j < n and src[j] == '"':
                    j += 1
                    end_pat = '"' + ("#" * hashes)
                    end = src.find(end_pat, j)
                    if end == -1:
                        FAILURES.append(f"{rel}:{line}: unterminated raw string")
                        return
                    line += src[i:end].count("\n")
                    i = end + len(end_pat)
                    continue
        # regular string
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
        # char literal (skip lifetimes like 'a or 'static)
        if ch == "'":
            if i + 2 < n and src[i + 1] == "\\":
                end = src.find("'", i + 2)
                if end != -1 and end - i <= 10:
                    i = end + 1
                    continue
            elif i + 2 < n and src[i + 2] == "'" and src[i + 1] != "\n":
                i += 3
                continue
            i += 1
            continue
        if ch in pairs:
            stack.append((ch, line))
        elif ch in closers:
            if not stack or stack[-1][0] != closers[ch]:
                FAILURES.append(f"{rel}:{line}: unmatched '{ch}'")
                return
            stack.pop()
        i += 1
    if stack:
        FAILURES.append(f"{rel}:{stack[-1][1]}: unclosed '{stack[-1][0]}'")


def check_askama_tags(rel: str) -> None:
    src = read(rel)
    if not src:
        return
    for open_kw, close_kw in [("if", "endif"), ("for", "endfor"), ("match", "endmatch")]:
        opens = len(re.findall(r"\{%-?\s*" + open_kw + r"\b", src))
        closes = len(re.findall(r"\{%-?\s*" + close_kw + r"\b", src))
        check(opens == closes, f"{rel}: Askama {open_kw} ({opens}) != {close_kw} ({closes})")


# 1. Migration 187 checks
mig = read("migrations/20261225000187_npd_agent_fee_kkt_and_buyer_name_v38.sql")
check("SET lock_timeout = '5s';" in mig, "Migration 187 missing lock_timeout")
check("RESET lock_timeout;" in mig, "Migration 187 missing RESET lock_timeout")
check("npd_agent_fee_kkt_mode" in mig, "Migration 187 missing npd_agent_fee_kkt_mode")
check("CHECK (npd_agent_fee_kkt_mode IN ('provision_income', 'expense_payout', 'manual_off'))" in mig, "Migration 187 missing mode CHECK")
check("ADD COLUMN IF NOT EXISTS npd_buyer_name TEXT" in mig, "Migration 187 missing npd_buyer_name")
check("CREATE OR REPLACE VIEW payout_report_rows" in mig and "n.buyer_name" in mig, "Migration 187 missing buyer_name in payout_report_rows")
check("CHECK (seller_legal_type = 'self_employed_npd')" in mig, "Migration 187 must hard-guard self_employed_npd only")
check("UNIQUE (report_version)" in mig, "Migration 187 must enforce UNIQUE(report_version) to prevent double fiscalization on policy switch")
check("receipt_url ~ '^https://'" in mig, "Migration 187 missing HTTPS CHECK on receipt_url")
check("240000000" in mig, "Migration 187 missing widened mspos_jobs_amount_check for NPD cap")
check("protect_confirmed_npd_agent_fee_receipt" in mig, "Migration 187 missing immutability trigger")
check("npd_fee_receipt_id UUID UNIQUE REFERENCES npd_agent_fee_receipts(id)" in mig, "Migration 187 missing mspos_jobs.npd_fee_receipt_id")
check("num_nonnulls(order_id, subscription_job, npd_fee_receipt_id) = 1" in mig, "Migration 187 missing 3-way exactly_one_sale_source")
check("record_npd_fee_receipt_proof" in mig, "Migration 187 missing MSPOS proof trigger")

# 2. Backend Rust contracts
elba_svc = read("crates/app/src/services/elba.rs")
check("pub npd_agent_fee_kkt_mode: String" in elba_svc, "services/elba.rs missing npd_agent_fee_kkt_mode field")
check("sublicense_extra_fee_bps, npd_agent_fee_kkt_mode" in elba_svc, "services/elba.rs missing SQL column")

elba_rt = read("crates/app/src/routes/elba.rs")
check("npd_agent_fee_kkt_mode" in elba_rt, "routes/elba.rs missing npd_agent_fee_kkt_mode")
check('"provision_income"' in elba_rt and '"expense_payout"' in elba_rt and '"manual_off"' in elba_rt, "routes/elba.rs missing policy validation")

reports_rt = read("crates/app/src/routes/payout_reports.rs")
check("npd_buyer_name" in reports_rt, "payout_reports.rs missing npd_buyer_name persistence")
check("enqueue_agent_fee_receipt_for_version" in reports_rt, "payout_reports.rs must queue KKT fee receipt on report accept")
check("НПД 6% · ИНН " in reports_rt, "payout_reports.rs lines() missing 6% INN/name formatting")

npd_rt = read("crates/app/src/routes/npd.rs")
check('if seller_legal_type != "self_employed_npd"' in npd_rt, "npd.rs must reject non-self_employed_npd")
check('"provision": sum' in npd_rt, "npd.rs missing tag 1217 provision payment amount")
check('"Type": "Expense"' in npd_rt, "npd.rs missing FNS 2024 Expense alternative")
check("pub(crate) fn csv_safe_cell" in npd_rt, "npd.rs missing csv_safe_cell formula neutralization")
check("Наименование покупателя" in npd_rt, "npd.rs CSV export missing buyer_name column")
check("enqueue_missing_agent_fee_receipts" in npd_rt and "process_agent_fee_receipts" in npd_rt, "npd.rs worker missing fee receipt pipeline")
check("FROM npd_agent_fee_receipts" in npd_rt, "npd.rs webhook/admin missing npd_agent_fee_receipts handling")
check("pub async fn update_fee_policy" in npd_rt and "pub async fn retry_fee_receipt" in npd_rt and "pub async fn confirm_fee_receipt" in npd_rt, "npd.rs missing admin fee receipt endpoints")
check("prior_revision_receipt" in npd_rt, "npd.rs missing double-fiscalization guard for revised reports (v2+)")
check('"unitCode": 0' in npd_rt and '"isInternetPayment": true' in npd_rt and '"calculationPlace": calculation_place' in npd_rt, "npd.rs missing FFD 1.2 CloudKassir receipt fields")
check("AND state = 'manual'" in npd_rt and "AND first_attempt IS NULL" in npd_rt, "npd.rs retry_fee_receipt must only retry unsent manual receipts")
check("super::payouts::audit" in npd_rt, "npd.rs admin actions must write payout_policy_events audit log")
check("mod tests" in npd_rt and "agent_fee_receipt_only_applies_to_self_employed_without_ip" in npd_rt and "csv_safe_cell_neutralizes_spreadsheet_formulas_and_quotes" in npd_rt, "npd.rs missing unit tests")
check("time::Date" not in npd_rt, "npd.rs must not use sqlx time::Date (sqlx time feature is disabled)")
check("sp.full_name" not in npd_rt, "npd.rs must use sp.legal_name (not sp.full_name)")

# Verify AgentSign/PurveyorData are never emitted inside build_agent_fee_receipt_payload
m_builder = re.search(r"pub\(crate\) fn build_agent_fee_receipt_payload\b.*?\n\}", npd_rt, re.S)
check(m_builder is not None, "Could not locate build_agent_fee_receipt_payload")
if m_builder:
    body_fn = m_builder.group(0)
    # Only comments may mention AgentSign/PurveyorData; JSON keys must never include them
    code_lines = "\n".join(ln for ln in body_fn.splitlines() if not ln.lstrip().startswith("//"))
    check("AgentSign" not in code_lines and "PurveyorData" not in code_lines, "Check #2 must NEVER include AgentSign or PurveyorData keys")

mspos_rt = read("crates/app/src/routes/mspos.rs")
check("x-miro-npd-fee" in mspos_rt and "npd_fee_sdk" in mspos_rt, "mspos.rs missing X-Miro-Npd-Fee capability guard")
check("npd_fee_receipt_id" in mspos_rt, "mspos.rs missing npd_fee_receipt_id in Pull/Confirm")

mod_rt = read("crates/app/src/routes/mod.rs")
check("/admin/payouts/npd-register/fee-policy" in mod_rt, "routes/mod.rs missing fee-policy route")
check("/admin/payouts/npd-register/fee-receipts/{id}/retry" in mod_rt, "routes/mod.rs missing fee-receipts retry route")
check("/admin/payouts/npd-register/fee-receipts/{id}/confirm" in mod_rt, "routes/mod.rs missing fee-receipts confirm route")

# 3. Templates & Askama balance
tpl_lib = read("crates/templates/src/lib.rs")
check("pub struct AdminNpdFeeReceiptRow" in tpl_lib, "templates/src/lib.rs missing AdminNpdFeeReceiptRow")
check("pub npd_agent_fee_kkt_mode: String" in tpl_lib and "pub npd_agent_fee_kkt_mode:String" in tpl_lib, "templates/src/lib.rs missing npd_agent_fee_kkt_mode fields")

for tpl in [
    "crates/templates/templates/admin_elba.html",
    "crates/templates/templates/admin_npd_register.html",
    "crates/templates/templates/npd_summaries.html",
    "crates/templates/templates/npd_events.html",
]:
    check_askama_tags(tpl)

check("npd_agent_fee_kkt_mode" in read("crates/templates/templates/admin_elba.html"), "admin_elba.html missing selector")
check("npd-agent-fee-kkt" in read("crates/templates/templates/admin_npd_register.html"), "admin_npd_register.html missing fee KKT section")
check("buyer_name" in read("crates/templates/templates/npd_summaries.html"), "npd_summaries.html missing buyer_name")
check("buyer_name" in read("crates/templates/templates/npd_events.html"), "npd_events.html missing buyer_name")

# 4. Rust delimiter balance on all touched Rust files
for rs in [
    "crates/app/src/services/elba.rs",
    "crates/app/src/routes/elba.rs",
    "crates/app/src/routes/payout_reports.rs",
    "crates/app/src/routes/npd.rs",
    "crates/app/src/routes/mspos.rs",
    "crates/app/src/routes/fiscal_review.rs",
    "crates/app/src/services/receipt_mail.rs",
    "crates/app/src/routes/mod.rs",
    "crates/templates/src/lib.rs",
]:
    check_rust_delimiters(rs)

# 4b. Pass-2 cross-module hardening checks
elba_route = read("crates/app/src/routes/elba.rs")
check(
    "npd_agent_fee_kkt_mode=coalesce($4, npd_agent_fee_kkt_mode)" in elba_route,
    "elba.rs must preserve existing npd_agent_fee_kkt_mode via coalesce when omitted",
)

npd_route = read("crates/app/src/routes/npd.rs")
check('fiscal_route != "cloudkassir"' in npd_route, "npd.rs webhook must verify fiscal_route == cloudkassir")
check("duplicate_provider_id" in npd_route, "npd.rs webhook must return 409 on duplicate provider_receipt_id")
check("DELETE FROM mspos_jobs" in npd_route, "npd.rs confirm_fee_receipt must purge unclaimed mspos_jobs")
check("c.is_whitespace()" in npd_route, "npd.rs csv_safe_cell must trim Unicode leading whitespace")

receipt_mail = read("crates/app/src/services/receipt_mail.rs")
check(
    'matches!(self.kind.as_str(), "Income" | "IncomeReturn" | "Expense")' in receipt_mail,
    "receipt_mail.rs must allow Expense kind",
)
check('"Expense" => "Чек расхода"' in receipt_mail, "receipt_mail.rs must render Expense subject/heading")
check("j.npd_fee_receipt_id" in receipt_mail, "receipt_mail.rs must coalesce j.npd_fee_receipt_id")

fiscal_review = read("crates/app/src/routes/fiscal_review.rs")
check(
    "coalesce(j.order_id::text,j.subscription_job::text,j.npd_fee_receipt_id::text" in fiscal_review,
    "fiscal_review.rs show() must coalesce nullable order_id",
)
check('"Expense"=>"Расход"' in fiscal_review, "fiscal_review.rs must label Expense as Расход")
check("WHEN 'Expense' THEN '3'" in fiscal_review, "fiscal_review.rs sync() must map Expense to OFD op 3")
check(
    "coalesce(order_id,subscription_job,npd_fee_receipt_id)" in fiscal_review,
    "fiscal_review.rs save() snapshot must coalesce nullable order_id",
)

# 5. Documentation for future AI agents & engineers
doc17 = read("docs/agents/17-npd-agent-kkt-receipts.md")
for needle in [
    "self_employed_npd",
    "provision_income",
    "expense_payout",
    "1217",
    "1054",
    "ЗГ-2-20/15925@",
    "СД-17-3/676@",
    "DO NOT BREAK",
    "buyer_name",
    "csv_safe_cell",
]:
    check(needle in doc17, f"docs/agents/17-npd-agent-kkt-receipts.md missing '{needle}'")

check("17-npd-agent-kkt-receipts.md" in read("AGENTS.md"), "AGENTS.md must link 17-npd-agent-kkt-receipts.md")
check("17-npd-agent-kkt-receipts.md" in read("docs/agents/03-marketplace-payments-legal.md"), "03-marketplace-payments-legal.md must link 17-npd-agent-kkt-receipts.md")

# 6. Forbidden term check in new files
forbidden = ("esc" + "row", "эск" + "роу")
for rel in [
    "migrations/20261225000187_npd_agent_fee_kkt_and_buyer_name_v38.sql",
    "docs/agents/17-npd-agent-kkt-receipts.md",
]:
    low = read(rel).lower()
    for term in forbidden:
        check(term not in low, f"Forbidden term in {rel}")

if FAILURES:
    print("FAIL release-gate-v38:")
    for f in FAILURES:
        print(" -", f)
    sys.exit(1)

print("PASS release-gate-v38: all 54-FZ/422-FZ NPD KKT, buyer_name, CSV safety, template & docs checks succeeded.")
