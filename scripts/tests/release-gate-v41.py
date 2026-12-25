#!/usr/bin/env python3
"""Release Gate v41 — Closure Audit & Integration Verification.

Checks all Batch 1–3 integrations, subtle compile invariants (unescaped quotes,
mail::send_plain_notice signature, nullable email guard, SHA-256 constant-time
token check, Rust lexer delimiter balance, Askama tag balance, Python syntax,
and zero forbidden payment terms).
"""
from __future__ import annotations

import py_compile
import re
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
        # Raw strings r#"..."#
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
            # Lifetime vs char literal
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
    opens_if = len(re.findall(r"\{%-?\s*if\b", src))
    closes_if = len(re.findall(r"\{%-?\s*endif\b", src))
    opens_for = len(re.findall(r"\{%-?\s*for\b", src))
    closes_for = len(re.findall(r"\{%-?\s*endfor\b", src))
    opens_blk = len(re.findall(r"\{%-?\s*block\b", src))
    closes_blk = len(re.findall(r"\{%-?\s*endblock\b", src))
    check(opens_if == closes_if, f"{rel}: unbalanced if/endif ({opens_if} vs {closes_if})")
    check(opens_for == closes_for, f"{rel}: unbalanced for/endfor ({opens_for} vs {closes_for})")
    check(opens_blk == closes_blk, f"{rel}: unbalanced block/endblock ({opens_blk} vs {closes_blk})")


def main() -> int:
    # 1. Delimiter balance across every modified Rust file in v41
    rs_files = [
        "crates/app/src/services/commerce_plus.rs",
        "crates/app/src/services/mail.rs",
        "crates/app/src/services/ops.rs",
        "crates/app/src/services/release_scanner.rs",
        "crates/app/src/services/newsletter.rs",
        "crates/app/src/routes/maturity_v40.rs",
        "crates/app/src/routes/payout_statement_sync.rs",
        "crates/app/src/routes/catalog.rs",
        "crates/app/src/routes/mod.rs",
        "crates/templates/src/lib.rs",
    ]
    for rf in rs_files:
        check_rust_delimiters(rf)

    # 2. Askama template balance
    tpl_files = [
        "crates/templates/templates/basket.html",
        "crates/templates/templates/admin_b2b.html",
        "crates/templates/templates/admin_promos.html",
        "crates/templates/templates/account_b2b_invoices.html",
        "crates/templates/templates/admin_health.html",
        "crates/templates/templates/module_detail.html",
    ]
    for tf in tpl_files:
        check_askama_balance(tf)

    # 3. Route wiring in routes/mod.rs
    mod_rs = read("crates/app/src/routes/mod.rs")
    for needle in [
        '"/api/v1/b2b/inn-lookup"',
        '"/api/internal/b2b-match"',
        '"/admin/b2b/{id}/upd"',
        '"/admin/bundles/{id}/items"',
        '"/admin/bundles/{id}/items/{module_id}/remove"',
    ]:
        check(needle in mod_rs, f"routes/mod.rs missing route {needle}")

    # 4. commerce_plus.rs helpers
    cp = read("crates/app/src/services/commerce_plus.rs")
    for needle in [
        "pub fn translit_ru(",
        "pub fn supplier_requisites_from_env(",
        "pub async fn lookup_inn_dadata(",
        "pub async fn accrue_partner_reward_tx(",
        "pub async fn redeem_promo_atomic(",
        "suggestions.dadata.ru",
        "Mir OpenCart - B2B Invoice (PDF copy)",
        "transliterates_russian_text_for_pdf",
    ]:
        check(needle in cp, f"commerce_plus.rs missing {needle}")

    # 5. mail.rs send_plain_notice safety
    mail = read("crates/app/src/services/mail.rs")
    check("pub async fn send_plain_notice(" in mail, "mail.rs missing send_plain_notice")
    check("!target_path.starts_with(\"//\")" in mail, "mail.rs missing protocol-relative URL guard")

    # 6. maturity_v40.rs fixes & handlers
    mv = read("crates/app/src/routes/maturity_v40.rs")
    check("mail::send_action(" not in mv, "maturity_v40.rs must not call mail::send_action with wrong args")
    check("mail::send_plain_notice(" in mv, "maturity_v40.rs missing mail::send_plain_notice call")
    check("Sha256::digest" in mv and "ct_eq" in mv, "maturity_v40.rs missing SHA-256 constant-time token check")
    check('style=\\"border:1px solid #cbd5e1' in mv, "maturity_v40.rs print_b2b_invoice missing escaped quotes")
    check("state.cache.bump_catalog()" in mv, "maturity_v40.rs missing catalog cache invalidation for bundles")
    check("accrue_partner_reward_tx" in mv, "maturity_v40.rs missing partner reward accrual")

    # 7. payout_statement_sync.rs post-commit match
    pss = read("crates/app/src/routes/payout_statement_sync.rs")
    commit_pos = pss.find("tx.commit().await?;")
    match_pos = pss.find("auto_match_bank_payment")
    check(commit_pos != -1 and match_pos > commit_pos, "payout_statement_sync.rs must run auto_match_bank_payment AFTER tx.commit()")

    # 8. ops.rs TG alerts + SKIP LOCKED release email dispatch + nullable email guard
    ops = read("crates/app/src/services/ops.rs")
    for needle in [
        "OPS_ALERT_TG_BOT_TOKEN",
        "OPS_ALERT_TG_CHAT_ID",
        "api.telegram.org/bot",
        "send_owner_tg_alert",
        "dispatch_pending_release_emails",
        "FOR UPDATE OF a SKIP LOCKED",
        "AND u.email IS NOT NULL",
        "email_claim","send_attempts","retry_at",
        "Policy::none()",
    ]:
        check(needle in ops, f"ops.rs missing {needle}")

    # 9. release_scanner.rs populates ocmod_check_status & php_compat
    rs = read("crates/app/src/services/release_scanner.rs")
    check(rs.count("ocmod_check_status = $") >= 2, "release_scanner.rs must update ocmod_check_status in both UPDATE branches")
    check(rs.count("php_compat = $") >= 2, "release_scanner.rs must update php_compat in both UPDATE branches")

    # 10. catalog.rs + templates surface seller_response_label
    check("seller_response_label" in read("crates/templates/src/lib.rs"), "templates/src/lib.rs missing seller_response_label")
    check("seller_avg_response_minutes" in read("crates/app/src/routes/catalog.rs"), "catalog.rs missing seller_avg_response_minutes")
    check("seller_response_label" in read("crates/templates/templates/module_detail.html"), "module_detail.html missing seller_response_label")

    # 11. UI polish & cleanups
    basket = read("crates/templates/templates/basket.html")
    check("parseTotalKopecks()" in basket and "amount_kopecks:100000" not in basket, "basket.html must compute real total kopecks")
    check('href="/admin/ops"' in read("crates/templates/templates/admin_health.html"), "admin_health.html missing /admin/ops link")
    check(".unwrap()" not in read("crates/app/src/services/newsletter.rs"), "newsletter.rs still contains bare .unwrap()")

    # 12. Env, docs, Python helper
    env_ex = read(".env.example")
    for k in ["DADATA_API_KEY", "B2B_STATEMENT_TOKEN", "B2B_MATCH_URL", "B2B_SUPPLIER_INN"]:
        check(k in env_ex, f".env.example missing {k}")
    check("docs/agents/20-closure-audit-v41.md" in read("AGENTS.md"), "AGENTS.md missing 20-closure-audit-v41.md link")
    check((ROOT / "docs/agents/20-closure-audit-v41.md").exists(), "missing docs/agents/20-closure-audit-v41.md")

    try:
        py_compile.compile(str(ROOT / "scripts/sber_statements.py"), doraise=True)
    except py_compile.PyCompileError as exc:
        FAILS.append(f"sber_statements.py syntax error: {exc}")

    # 13. Forbidden payment terms across all v41-touched files
    forbidden = re.compile(r"(esc" + r"row|эск" + r"роу)", re.IGNORECASE)
    for rel in rs_files + tpl_files + ["docs/agents/20-closure-audit-v41.md", "scripts/sber_statements.py"]:
        txt = read(rel)
        m = forbidden.search(txt)
        check(m is None, f"forbidden payment term in {rel}: {m.group(0) if m else ''}")

    if FAILS:
        print("RELEASE GATE v41 FAILED:")
        for f in FAILS:
            print(f"  - {f}")
        return 1
    print("RELEASE GATE v41 PASSED (all checks OK)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
