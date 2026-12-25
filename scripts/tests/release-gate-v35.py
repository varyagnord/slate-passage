#!/usr/bin/env python3
"""Release Gate v35: Russian e-commerce & OpenCart newsroom, weekly digest, native social, VC/Habr adapt, IndexNow & CTAs."""
import gzip
import importlib.util
import io
import pathlib
import re
import subprocess
import sys
import zlib

ROOT = pathlib.Path(__file__).resolve().parents[2]


def load_collector():
    spec = importlib.util.spec_from_file_location(
        "newsroom_collect",
        ROOT / "crates/app/src/services/newsroom_collect.py",
    )
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def rust_delimiters_balanced(src: str, filename: str):
    """Lexer-aware check for (), [], {} balance in Rust code (handles comments, strings, raw strings, char literals)."""
    i = 0
    n = len(src)
    stack = []
    pairs = {')': '(', ']': '[', '}': '{'}
    line = 1
    while i < n:
        ch = src[i]
        if ch == '\n':
            line += 1
            i += 1
            continue
        # Line comment
        if ch == '/' and i + 1 < n and src[i + 1] == '/':
            i += 2
            while i < n and src[i] != '\n':
                i += 1
            continue
        # Nested block comment
        if ch == '/' and i + 1 < n and src[i + 1] == '*':
            depth = 1
            i += 2
            while i < n and depth > 0:
                if src[i] == '\n':
                    line += 1
                if src[i] == '/' and i + 1 < n and src[i + 1] == '*':
                    depth += 1
                    i += 2
                elif src[i] == '*' and i + 1 < n and src[i + 1] == '/':
                    depth -= 1
                    i += 2
                else:
                    i += 1
            continue
        # Raw string r#"..."# or br#"..."#
        if (ch == 'r' or (ch == 'b' and i + 1 < n and src[i + 1] == 'r')):
            j = i + (2 if ch == 'b' else 1)
            hashes = 0
            while j < n and src[j] == '#':
                hashes += 1
                j += 1
            if j < n and src[j] == '"':
                j += 1
                end_seq = '"' + ('#' * hashes)
                end_idx = src.find(end_seq, j)
                assert end_idx != -1, f"{filename}:{line}: unterminated raw string"
                line += src[j:end_idx].count('\n')
                i = end_idx + len(end_seq)
                continue
        # Normal string "..." or byte string b"..."
        if ch == '"' or (ch == 'b' and i + 1 < n and src[i + 1] == '"'):
            i += 2 if ch == 'b' else 1
            while i < n:
                if src[i] == '\\':
                    i += 2
                    continue
                if src[i] == '\n':
                    line += 1
                if src[i] == '"':
                    i += 1
                    break
                i += 1
            continue
        # Char literal ('a', '\n', '\'') vs lifetime ('a, 'static)
        if ch == "'":
            if i + 2 < n and src[i + 1] == '\\':
                # escaped char literal like '\'' or '\n' or '\u{...}'
                k = i + 2
                while k < n and src[k] != "'" and src[k] != '\n' and (k - i) < 12:
                    k += 1
                if k < n and src[k] == "'":
                    i = k + 1
                    continue
            elif i + 2 < n and src[i + 2] == "'" and src[i + 1] != '\n':
                i += 3
                continue
            i += 1
            continue
        if ch in '([{':
            stack.append((ch, line))
        elif ch in ')]}':
            assert stack and stack[-1][0] == pairs[ch], (
                f"{filename}:{line}: unexpected '{ch}', stack top={stack[-1] if stack else None}"
            )
            stack.pop()
        i += 1
    assert not stack, f"{filename}: unclosed delimiters {stack[-5:]}"


def test_collector_unit():
    mod = load_collector()

    # 1. Valid gzip stream
    payload = ("<rss><channel><item><title>Честный ЗНАК и OpenCart</title></item></channel></rss>").encode("utf-8")
    gz_bytes = gzip.compress(payload)
    out = mod.read_bounded(io.BytesIO(gz_bytes), "gzip", limit=65_536)
    assert out == payload, "gzip decompression mismatch"

    # 2. Valid zlib deflate & raw deflate
    z_bytes = zlib.compress(payload)
    assert mod.read_bounded(io.BytesIO(z_bytes), "deflate", limit=65_536) == payload
    co = zlib.compressobj(wbits=-zlib.MAX_WBITS)
    raw_def = co.compress(payload) + co.flush()
    assert mod.read_bounded(io.BytesIO(raw_def), "deflate", limit=65_536) == payload

    # 3. Zip-bomb protection (tiny gzip expanding past limit must raise ValueError!)
    bomb = gzip.compress(b"A" * 120_000)
    assert len(bomb) < 1000, "sanity: bomb should compress well"
    failed = False
    try:
        mod.read_bounded(io.BytesIO(bomb), "gzip", limit=16_384)
    except ValueError:
        failed = True
    assert failed, "zip bomb was NOT rejected!"

    # 4. Unsupported encoding rejected
    bad_enc = False
    try:
        mod.read_bounded(io.BytesIO(b"abc"), "br", limit=1024)
    except ValueError:
        bad_enc = True
    assert bad_enc, "unsupported encoding br was NOT rejected!"

    # 5. URL whitelist with Habr ?fl=ru and Punycode Честный ЗНАК
    rules = ["habr.com/ru", "xn--80ajghhoc2aj1c8b.xn--p1ai", "oborot.ru"]
    assert mod.approved("https://habr.com/ru/rss/hubs/e_commerce/articles/all/?fl=ru&utm_source=x", rules) == (
        "https://habr.com/ru/rss/hubs/e_commerce/articles/all/?fl=ru"
    )
    assert mod.approved("https://xn--80ajghhoc2aj1c8b.xn--p1ai/news/2026/", rules) == (
        "https://xn--80ajghhoc2aj1c8b.xn--p1ai/news/2026/"
    )
    rejected = False
    try:
        mod.approved("https://evil.example/rss", rules)
    except ValueError:
        rejected = True
    assert rejected, "unapproved domain must be rejected"

    # 6. Cross-feed clustering across distinct domains
    items = [
        {
            "url": "https://www.php.net/releases/8_4_5.php",
            "title": "PHP 8.4.5 Release Announcement",
            "text": "The PHP development team announces the immediate availability of PHP 8.4.5 security fix.",
            "date": "2026-12-24",
        },
        {
            "url": "https://oborot.ru/news/markirovka-chestnyj-znak-odezhda-2026/",
            "title": "Честный ЗНАК расширяет обязательную маркировку одежды для интернет-магазинов с марта",
            "text": "Операторы маркировки Честный ЗНАК и ФНС уточнили правила передачи кодов маркировки через онлайн-кассы 54-ФЗ для интернет-магазинов.",
            "date": "2026-12-23",
        },
        {
            "url": "https://e-pepper.ru/news/chestnyj-znak-markirovka-odezhdy-54-fz.html",
            "title": "Маркировка одежды Честный ЗНАК и 54-ФЗ: новые правила для интернет-магазинов",
            "text": "С марта интернет-магазины обязаны проверять коды маркировки Честный ЗНАК при пробитии чеков по 54-ФЗ и отгрузке заказов.",
            "date": "2026-12-24",
        },
    ]
    clustered = mod.cluster_items(items)
    assert len(clustered) == 3
    # Corroborated 2-source story should rank first!
    assert clustered[0]["corroborated"] == 2
    assert clustered[1]["corroborated"] == 2
    assert clustered[0]["cluster"] == clustered[1]["cluster"]
    assert len(clustered[0]["peers"]) == 1
    assert clustered[0]["peers"][0] != clustered[0]["url"]
    assert clustered[2]["corroborated"] == 1
    assert clustered[2]["peers"] == []
    print("[OK] Collector Python unit tests (gzip, deflate, zip-bomb, URL rules, cross-feed clustering)")


def test_contracts_and_syntax():
    # Migration 185
    mig = (ROOT / "migrations/20261225000185_newsroom_ecom_growth_v35.sql").read_text(encoding="utf-8")
    for tok in ["SET LOCAL lock_timeout", "'digest'", "newsroom_one_week", "oborot.ru", "habr.com/ru", "digest_weekly"]:
        assert tok in mig, f"Missing {tok} in migration 185"

    # Rust files: contract checks + lexer delimiter check
    rs_targets = [
        "crates/templates/src/lib.rs",
        "crates/app/src/services/newsroom.rs",
        "crates/app/src/routes/newsroom.rs",
        "crates/app/src/services/autopublish.rs",
        "crates/app/src/routes/blog.rs",
        "crates/app/src/routes/news.rs",
        "crates/app/src/routes/mod.rs",
    ]
    for rel in rs_targets:
        src = (ROOT / rel).read_text(encoding="utf-8")
        rust_delimiters_balanced(src, rel)

    nr = (ROOT / "crates/app/src/services/newsroom.rs").read_text(encoding="utf-8")
    for tok in ["parse_story_with_limits", "(1..=9)", "is_digest", "2600–4800", "3500–6500", "digest_weekly", "peers"]:
        assert tok in nr, f"Missing {tok} in newsroom.rs"

    rnr = (ROOT / "crates/app/src/routes/newsroom.rs").read_text(encoding="utf-8")
    for tok in ["preset_ru_ecom", "CURATED_RU_ECOM_FEEDS", "digest_weekday", "require_same_origin", "admin.fresh"]:
        assert tok in rnr, f"Missing {tok} in routes/newsroom.rs"

    ap = (ROOT / "crates/app/src/services/autopublish.rs").read_text(encoding="utf-8")
    for tok in ["{{bullets}}", "{{takeaway}}", "{{discussion_prompt}}", "default_discussion_prompt", "is_generic_template"]:
        assert tok in ap, f"Missing {tok} in autopublish.rs"

    blog = (ROOT / "crates/app/src/routes/blog.rs").read_text(encoding="utf-8")
    for tok in ["adapt_external", "indexnow::enqueue_path", "indexnow::wake()", "plainto_tsquery('russian'", "ai_provider::reserve"]:
        assert tok in blog, f"Missing {tok} in routes/blog.rs"
    assert blog.count("indexnow::enqueue_path") >= 2, "Expected IndexNow enqueue on both edit_post and publish_post"

    news = (ROOT / "crates/app/src/routes/news.rs").read_text(encoding="utf-8")
    assert "indexnow::enqueue_path" in news and "indexnow::wake()" in news

    mod_rs = (ROOT / "crates/app/src/routes/mod.rs").read_text(encoding="utf-8")
    assert '"/admin/blog/adapt-external"' in mod_rs

    # Templates & JS
    ba = (ROOT / "crates/templates/templates/blog_article.html").read_text(encoding="utf-8")
    for tok in ["/catalog", "/exchange", "/seller/transfer", "/news/rss.xml", "/news/dzen.xml"]:
        assert tok in ba, f"Missing {tok} in blog_article.html"

    ab = (ROOT / "crates/templates/templates/admin_blog.html").read_text(encoding="utf-8")
    for tok in ['data-adapt-target="vc"', 'data-adapt-target="habr"', 'data-adapt-target="social_pack"']:
        assert tok in ab, f"Missing {tok} in admin_blog.html"

    anr = (ROOT / "crates/templates/templates/admin_newsroom.html").read_text(encoding="utf-8")
    for tok in ['value="digest"', 'value="preset_ru_ecom"', 'name="digest_weekly"', 'name="digest_weekday"']:
        assert tok in anr, f"Missing {tok} in admin_newsroom.html"

    js_path = ROOT / "crates/templates/static/js/blog-desk.js"
    js_txt = js_path.read_text(encoding="utf-8")
    assert "/admin/blog/adapt-external" in js_txt
    # Check JS syntax with node --check
    res = subprocess.run(["node", "--check", str(js_path)], capture_output=True, text=True)
    assert res.returncode == 0, f"JS syntax error: {res.stderr}"

    # Zero forbidden payment terminology in any v35 touched file
    all_v35 = rs_targets + [
        "migrations/20261225000185_newsroom_ecom_growth_v35.sql",
        "crates/app/src/services/newsroom_collect.py",
        "crates/app/src/services/blog_rules.txt",
        "crates/templates/templates/admin_newsroom.html",
        "crates/templates/templates/admin_blog.html",
        "crates/templates/static/js/blog-desk.js",
        "crates/templates/templates/blog_article.html",
    ]
    for rel in all_v35:
        txt = (ROOT / rel).read_text(encoding="utf-8").lower()
        bad_en, bad_ru = "esc" + "row", "эск" + "роу"
        assert bad_en not in txt and bad_ru not in txt, f"Forbidden terminology found in {rel}"

    print("[OK] Contracts, Rust delimiter balance, JS syntax, and terminology checks passed")


if __name__ == "__main__":
    test_collector_unit()
    test_contracts_and_syntax()
    print("RELEASE GATE v35: PASS")
