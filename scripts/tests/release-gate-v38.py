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


# Integration with RED. Test the active sale-level protocol and reject a second emitter.
sale = next((ROOT / "migrations").glob("*199_sale*.sql")).read_text()
snapshot = read("migrations/20261226000206_npd_report_buyer_name.sql")
routes = ROOT / "crates/app/src/routes"
reports = (routes / "payout_reports.rs").read_text()
npd = (routes / "npd.rs").read_text()
for needle in ["UNIQUE (fee_order,fee_contract)", "ON CONFLICT(fee_order,fee_contract) DO NOTHING",
               "CREATE TRIGGER preserve_sale_fee", "operation='sale_fee' AND kind='Income'",
               "NOT p.is_test", "NOT p.smoke", "marketplace_refund_operations", "self_employed_npd"]:
    check(needle in sale, f"Missing sale guard {needle}")
for path in (ROOT / "migrations").glob("202612260002*.sql"):
    sql = path.read_text().lower()
    check(not re.search(r"alter\s+table\s+mspos_jobs|npd_agent_fee_receipts|npd_fee_receipt_id", sql),
          f"Competing receipt scheme in {path.name}")
for needle in ["mspos_jobs", "queue_sale_fee", "fee_receipt", "cloudkassir"]:
    check(needle not in reports.lower(), f"Reports must not emit receipts via {needle}")
check("n.buyer_name" in snapshot and "npd_buyer_name" in reports, "Buyer snapshot missing")
check("csv_safe_cell(&r.buyer_name)" in npd and "Наименование покупателя" in npd, "CSV buyer name or quoting missing")
check(npd.count("SELECT queue_sale_fee(") == 1, "Expected one sale fee entry point")
mspos = (routes / "mspos.rs").read_text()
for needle in ["mspos-npd-offset-v3", "sale_fee_sdk", "j.fee_order", "marketplace_refund_operations"]:
    check(needle in mspos, f"Missing terminal guard {needle}")
check("j.fee_order" in read("crates/app/src/services/receipt_mail.rs"), "Commission mail missing")
check("fee_contract" in (routes / "fiscal_review.rs").read_text(), "Review must identify the contract")
check("fee-receipts" not in (routes / "mod.rs").read_text(), "Retired report emitter exposed")
desk = read("crates/templates/templates/admin_npd_register.html")
check("npd_offsets.html" in desk and "settlements" in desk, "Missing sale offsets or settlement journal")
check("npd_agent_fee_kkt_mode" not in read("crates/templates/templates/admin_elba.html"), "Competing route exposed")
for tpl in [
    "crates/templates/templates/admin_elba.html",
    "crates/templates/templates/admin_npd_register.html",
    "crates/templates/templates/npd_summaries.html",
    "crates/templates/templates/npd_events.html",
]:
    check_askama_tags(tpl)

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

# 6. Forbidden term check in new files
forbidden = ("esc" + "row", "эск" + "роу")
for rel in [
    "migrations/20261226000206_npd_report_buyer_name.sql",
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

print("PASS release-gate-v38: RED sale-level NPD KKT, buyer_name, CSV safety, template & docs checks succeeded.")
