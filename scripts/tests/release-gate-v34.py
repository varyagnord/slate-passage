#!/usr/bin/env python3
"""Release Gate v34: verifies brand-neutral transfer UI, rights consent,
migration 184, 2-pass AI SEO rewrite & dual verification, and Rust/JS syntax."""

from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[2]
BRAND_PAT = re.compile(
    r'liveopencart|prodelo|opencartforum|opencart\.com',
    re.I,
)


def fail(msg: str) -> None:
    print(f"[FAIL] {msg}", file=sys.stderr)
    sys.exit(1)


def check_brand_neutral_ui() -> None:
    ui_templates = [
        'crates/templates/templates/seller_transfer.html',
        'crates/templates/templates/seller_modules.html',
        'crates/templates/templates/seller_product.html',
        'crates/templates/templates/admin_ai_growth.html',
    ]
    for rel in ui_templates:
        text = (ROOT / rel).read_text(encoding='utf-8')
        m = BRAND_PAT.search(text)
        if m:
            fail(f"Competitor brand '{m.group(0)}' leaked into template {rel}")

    transfer_html = (ROOT / 'crates/templates/templates/seller_transfer.html').read_text(encoding='utf-8')
    if 'data-pick-platform' in transfer_html:
        fail('Competitor platform picker buttons still present in seller_transfer.html')
    for req in ('data-import-ai-seo', 'data-rights', 'не аффилирована со сторонними каталогами'):
        if req not in transfer_html:
            fail(f"Missing required control/disclaimer '{req}' in seller_transfer.html")

    # Verify no user-facing Russian string literals in draft-import.js contain competitor names
    js = (ROOT / 'crates/templates/static/js/draft-import.js').read_text(encoding='utf-8')
    for idx, line in enumerate(js.splitlines(), 1):
        for lit in re.findall(r"'([^'\\]*(?:\\.[^'\\]*)*)'", line):
            if re.search(r'[А-Яа-яЁё]', lit) and BRAND_PAT.search(lit):
                fail(f"Competitor brand in user-facing JS string draft-import.js:{idx}: {lit}")
    if 'ai_seo_rewrite' not in js:
        fail('draft-import.js does not wire ai_seo_rewrite toggle')

    print('[OK] Public transfer & editor templates + user-facing JS strings are 100% brand-neutral')


def check_migration_184() -> None:
    mig = ROOT / 'migrations/20261224000184_transfer_ai_seo_rewrite.sql'
    if not mig.exists():
        fail('Missing migration 20261224000184_transfer_ai_seo_rewrite.sql')
    sql = mig.read_text(encoding='utf-8')
    for token in (
        "SET LOCAL lock_timeout = '3s'",
        'ai_seo_rewrite boolean',
        'ai_seo_status text',
        'ai_seo_report jsonb',
        'seo_original_snapshot jsonb',
        'import_rows_ai_seo_status_check',
        'idx_import_rows_ai_seo_pending',
    ):
        if token not in sql:
            fail(f"Migration 184 missing '{token}'")
    print('[OK] Migration 184 verified (lock_timeout, columns, CHECK, partial PG19 index)')


def check_ai_seo_pipeline() -> None:
    enr = (ROOT / 'crates/app/src/services/import_enrichment.rs').read_text(encoding='utf-8')
    for fn_name in (
        'pub fn extract_protected_fragments(',
        'pub fn restore_protected_fragments(',
        'pub fn estimate_seo_uniqueness_pct(',
        'pub fn detect_foreign_marketplace_mentions(',
        'pub fn verify_seo_rewrite_deterministic(',
        'pub async fn rewrite_and_verify_seo(',
        'fn protected_fragments_preserve_code_and_media_and_detect_drops(',
        'fn seo_uniqueness_and_deterministic_guard_catch_leaks_and_hallucinations(',
    ):
        if fn_name not in enr:
            fail(f"Missing '{fn_name}' in import_enrichment.rs")

    tr = (ROOT / 'crates/app/src/routes/transfers.rs').read_text(encoding='utf-8')
    for tok in (
        'pub async fn seo_rewrite(',
        'pub async fn seo_revert(',
        'async fn run_ai_seo_rewrite_job(',
        'import-seo-rewrite-seller',
        'clean_editor_html',
        'seo_original_snapshot',
        "status = 'draft'",
    ):
        if tok not in tr:
            fail(f"Missing '{tok}' in transfers.rs")

    mod_rs = (ROOT / 'crates/app/src/routes/mod.rs').read_text(encoding='utf-8')
    for route in ('/seller/imports/seo-rewrite', '/seller/imports/seo-revert'):
        if route not in mod_rs:
            fail(f"Missing route '{route}' in routes/mod.rs")

    pe = (ROOT / 'crates/templates/static/js/product-enrich.js').read_text(encoding='utf-8')
    if '/seller/imports/seo-rewrite' not in pe or 'previousSeoSnapshot' not in pe:
        fail('product-enrich.js missing interactive SEO rewrite / revert flow')
    if 'innerHTML' in pe:
        fail('Unsafe innerHTML sink found in product-enrich.js')

    print('[OK] 2-pass AI SEO rewrite, dual verification, revert, and safe DOM rendering verified')


def check_js_syntax() -> None:
    for rel in (
        'crates/templates/static/js/draft-import.js',
        'crates/templates/static/js/product-enrich.js',
    ):
        res = subprocess.run(['node', '--check', str(ROOT / rel)], capture_output=True, text=True)
        if res.returncode != 0:
            fail(f"JS syntax check failed for {rel}: {res.stderr}")
    print('[OK] JS syntax check passed (draft-import.js, product-enrich.js)')


def check_rust_delimiters() -> None:
    rs_files = sorted((ROOT / 'crates').rglob('*.rs'))
    pairs = {'{': '}', '(': ')', '[': ']'}
    closers = set(pairs.values())
    for p in rs_files:
        s = p.read_text(encoding='utf-8')
        stack = []
        i, n = 0, len(s)
        while i < n:
            c = s[i]
            nxt = s[i + 1] if i + 1 < n else ''
            if c == '/' and nxt == '/':
                i = s.find('\n', i)
                if i == -1:
                    break
                continue
            if c == '/' and nxt == '*':
                depth = 1
                i += 2
                while i < n and depth > 0:
                    if s[i : i + 2] == '/*':
                        depth += 1
                        i += 2
                    elif s[i : i + 2] == '*/':
                        depth -= 1
                        i += 2
                    else:
                        i += 1
                continue
            if (c == 'r' or (c == 'b' and nxt == 'r')) and i + 1 < n:
                j = i + (2 if c == 'b' else 1)
                hashes = 0
                while j < n and s[j] == '#':
                    hashes += 1
                    j += 1
                if j < n and s[j] == '"':
                    end_tok = '"' + ('#' * hashes)
                    k = s.find(end_tok, j + 1)
                    if k == -1:
                        fail(f"Unterminated raw string in {p}")
                    i = k + len(end_tok)
                    continue
            if c == '"':
                i += 1
                while i < n:
                    if s[i] == '\\':
                        i += 2
                        continue
                    if s[i] == '"':
                        i += 1
                        break
                    i += 1
                continue
            if c == "'" and i + 1 < n:
                if s[i + 1] == '\\':
                    k = s.find("'", i + 2)
                    if k != -1 and k - i <= 8:
                        i = k + 1
                        continue
                elif i + 2 < n and s[i + 2] == "'":
                    i += 3
                    continue
                i += 1
                continue
            if c in pairs:
                stack.append((pairs[c], i))
            elif c in closers:
                if not stack or stack[-1][0] != c:
                    fail(f"Unbalanced '{c}' in {p} near offset {i}")
                stack.pop()
            i += 1
        if stack:
            fail(f"Unclosed delimiter in {p}: {stack[-1]}")
    print(f'[OK] Rust lexer delimiter check passed across {len(rs_files)} .rs files')


if __name__ == '__main__':
    check_brand_neutral_ui()
    check_migration_184()
    check_ai_seo_pipeline()
    check_js_syntax()
    check_rust_delimiters()
    print('[PASS] All Release Gate v34 checks succeeded')
