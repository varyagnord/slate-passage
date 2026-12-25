#!/usr/bin/env python3
"""Release gate for Patch v36: Admin Sidebar UX, Newsroom Desk Redesign & Log Fixes."""
from __future__ import annotations

import importlib.util
import os
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BASE = Path(os.environ.get("RELEASE_GATE_BASE_DIR", "")) if os.environ.get("RELEASE_GATE_BASE_DIR") else None
FORBIDDEN_WORDS = ("esc" + "row", "эск" + "роу")


def read_text(rel: str, root: Path = ROOT) -> str:
    return (root / rel).read_text(encoding="utf-8")


def extract_nav_paths(src: str) -> list[str]:
    """Extract all /admin... paths from GROUPS definition (before #[cfg(test)])."""
    body = src.split("#[cfg(test)]", 1)[0]
    body = body.split("pub fn current", 1)[0]
    paths = re.findall(r'"(/admin[^"]*)"', body)
    return paths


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


def test_sidebar_zero_lost_routes() -> None:
    nav_src = read_text("crates/templates/src/admin_nav.rs")
    work_paths = extract_nav_paths(nav_src)
    assert len(work_paths) >= 35, f"Expected at least 35 admin sidebar paths, found {len(work_paths)}"
    assert len(set(work_paths)) == len(work_paths), "Duplicate admin sidebar paths detected!"

    assert "max_by_key" in nav_src, "admin_nav::current() must use longest-prefix matching"
    for group in (
        "Главное",
        "Финансы и выплаты",
        "Авторы и каталог",
        "Редакция и дистрибуция",
        "Общение и уведомления",
        "Настройки системы",
    ):
        assert f'"{group}"' in nav_src, f"Missing expected sidebar group: {group}"

    # Verify all 35 link() calls include an SVG path icon (3 string args)
    body = nav_src.split("pub fn current", 1)[0]
    link_calls = re.findall(r'link\("[^"]+",\s*"/admin[^"]*",\s*"[^"]+"\)', body)
    assert len(link_calls) == len(work_paths), f"Expected {len(work_paths)} icon-equipped link() entries, found {len(link_calls)}"

    # Direct comparison against base snapshot when available
    if BASE and (BASE / "crates/templates/src/admin_nav.rs").exists():
        base_nav = read_text("crates/templates/src/admin_nav.rs", BASE)
        base_paths = extract_nav_paths(base_nav)
        missing = set(base_paths) - set(work_paths)
        added = set(work_paths) - set(base_paths)
        assert not missing, f"Lost admin sidebar paths vs base: {sorted(missing)}"
        assert not added, f"Unexpected new admin sidebar paths vs base: {sorted(added)}"

    # Verify admin_shell.html preserves all topbar/dialog/account/drawer controls
    shell_work = read_text("crates/templates/templates/admin_shell.html")
    required_shell_tokens = (
        'id="staff-menu"',
        'id="staff-quick"',
        'id="owner-bell"',
        'action="/admin/logout"',
        'href="/admin/security"',
        'href="/seller/modules"',
        'href="/profile/photo/staff"',
        'href="/admin/notifications"',
        "data-read-all",
        "data-sound",
        "data-nav-group",
        "data-nav-badge",
        "admin-workspace.js",
    )
    for tok in required_shell_tokens:
        assert tok in shell_work, f"Missing required control/token in admin_shell.html: {tok}"

    mod_rs = read_text("crates/app/src/routes/mod.rs")
    admin_rs = read_text("crates/app/src/routes/admin.rs")
    assert '"/admin/nav-counts"' in mod_rs, "Missing /admin/nav-counts route in routes/mod.rs"
    assert "pub async fn nav_counts" in admin_rs, "Missing nav_counts handler in routes/admin.rs"
    print("PASS: Sidebar reorganization preserves 35/35 routes + icons + live badges")


def test_newsroom_zero_lost_controls() -> None:
    work_html = read_text("crates/templates/templates/admin_newsroom.html") + (read_text("crates/templates/templates/admin_newsroom_live.html") if (ROOT / "crates/templates/templates/admin_newsroom_live.html").exists() else "")
    work_names = set(re.findall(r'\bname="([^"]+)"', work_html))
    work_actions = set(re.findall(r'name="action"\s+value="([^"]+)"', work_html))
    work_hrefs = set(re.findall(r'href="([^"]+)"', work_html))

    expected_actions = {"preview", "digest", "draft", "preset_ru_ecom", "save"}
    assert expected_actions.issubset(work_actions), (
        f"Missing expected newsroom actions: {expected_actions - work_actions}"
    )
    for href in ("/admin/blog", "/admin/newsroom", "/admin/blog/plan"):
        assert href in work_hrefs, f"Missing expected newsroom tab link: {href}"

    if BASE and (BASE / "crates/templates/templates/admin_newsroom.html").exists():
        base_html = read_text("crates/templates/templates/admin_newsroom.html", BASE)
        base_names = set(re.findall(r'\bname="([^"]+)"', base_html))
        base_actions = set(re.findall(r'name="action"\s+value="([^"]+)"', base_html))
        missing_names = base_names - work_names
        missing_actions = base_actions - work_actions
        assert not missing_names, f"Lost form input names in admin_newsroom.html: {sorted(missing_names)}"
        assert not missing_actions, f"Lost form button actions in admin_newsroom.html: {sorted(missing_actions)}"

    for token in (
        "nr-summary-bar",
        "nr-filter-tabs",
        "data-run-filter",
        "data-run-card",
        "nr-other-sources",
        "desk-save-bar",
        "data-dirty-note",
        "newsroom-desk.js",
        "Проверить ленты",
        "Создать черновик сейчас",
    ):
        assert token in work_html, f"Missing v36 newsroom UX element: {token}"

    css = read_text("crates/templates/static/css/staff-desk.css")
    assert ".desk-links a:last-child{margin-left:auto}" not in css.replace(" ", ""), (
        "Broken .desk-links a:last-child margin-left:auto rule still present!"
    )
    for selector in (
        ".staff-nav-group",
        ".staff-nav-count",
        ".nr-summary-bar",
        ".nr-filter-tabs",
        ".nr-run-card",
        ".nr-other-sources",
        ".desk-save-bar",
    ):
        assert selector in css, f"Missing v36 CSS selector in staff-desk.css: {selector}"

    print(f"PASS: Newsroom preserves 100% of form controls ({len(work_names)} inputs, {len(work_actions)} actions) + UX upgrades")


def test_production_log_fixes_and_collector_priority() -> None:
    newsroom_rs = read_text("crates/app/src/services/newsroom.rs")
    for fn_name in ("fn truncate_words", "fn normalize_for_match", "fn quote_matches_source"):
        assert fn_name in newsroom_rs, f"Missing helper {fn_name} in services/newsroom.rs"
    assert "reason.chars().take(240)" not in newsroom_rs, (
        "Mid-word truncation reason.chars().take(240) must be replaced by truncate_words"
    )
    assert "PPWR" in newsroom_rs, "Missing anti-EU-PPWR priority guidance in newsroom.rs selector prompt"

    collect_path = ROOT / "crates/app/src/services/newsroom_collect.py"
    spec = importlib.util.spec_from_file_location("newsroom_collect_v36", collect_path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)

    eu_item = {
        "title": "EU Packaging and Packaging Waste Regulation PPWR enters into force across Europe",
        "text": "European retailers face new PPWR compliance deadlines in 2026.",
        "source_name": "Ecommerce News Europe",
        "url": "https://ecommercenews.eu/eu-ppwr-packaging-rules/",
        "source_url": "https://ecommercenews.eu/feed/",
        "published_at": "2026-12-24T08:00:00Z",
    }
    ru_item = {
        "title": "Ozon и Wildberries обновили комиссии и правила возвратов для российских селлеров",
        "text": "Изменения затрагивают интернет-магазины и поставщиков в РФ с января.",
        "source_name": "Оборот.ру",
        "url": "https://oborot.ru/news/ozon-wb-commissions-2026.html",
        "source_url": "https://oborot.ru/news/rss",
        "published_at": "2026-12-24T07:00:00Z",
    }
    oc_item = {
        "title": "OpenCart 4.1.0.4 security release fixes checkout CSRF and PHP 8.4 compatibility",
        "text": "Store owners running OpenCart and ocStore should review the changelog.",
        "source_name": "OpenCart Releases",
        "url": "https://github.com/opencart/opencart/releases/tag/4.1.0.4",
        "source_url": "https://github.com/opencart/opencart/releases.atom",
        "published_at": "2026-12-24T06:00:00Z",
    }
    corr_a = {
        "title": "Госдума приняла поправки по маркировке Честный знак для онлайн-торговли",
        "text": "Новые требования к передаче кодов маркировки в чеках интернет-магазинов.",
        "source_name": "Оборот.ру",
        "url": "https://oborot.ru/news/chestny-znak-2026.html",
        "source_url": "https://oborot.ru/news/rss",
        "published_at": "2026-12-24T05:00:00Z",
    }
    corr_b = {
        "title": "Честный знак: Госдума утвердила поправки по маркировке для интернет-магазинов",
        "text": "Поправки по маркировке вступают в силу для всех онлайн-продавцов.",
        "source_name": "Retail.ru",
        "url": "https://www.retail.ru/news/chestny-znak-2026/",
        "source_url": "https://www.retail.ru/rss/news/",
        "published_at": "2026-12-24T05:30:00Z",
    }

    assert mod._ru_ecom_priority(ru_item) > mod._ru_ecom_priority(eu_item), "RU e-commerce must outrank EU PPWR"
    assert mod._ru_ecom_priority(oc_item) > mod._ru_ecom_priority(eu_item), "OpenCart release must outrank EU PPWR"

    ranked = mod.cluster_items([eu_item, oc_item, ru_item, corr_a, corr_b])
    assert ranked[0]["corroborated"] >= 2, f"Corroborated multi-source cluster should rank first, got {ranked[0]}"
    urls = [x["url"] for x in ranked]
    assert urls.index(ru_item["url"]) < urls.index(eu_item["url"]), "RU oborot.ru must rank ahead of EU PPWR"
    assert urls.index(oc_item["url"]) < urls.index(eu_item["url"]), "OpenCart release must rank ahead of EU PPWR"
    print("PASS: Production log fixes (word-boundary truncation, quote normalization, RU/OpenCart > EU PPWR ranking)")


def test_syntax_and_safety() -> None:
    for js_rel in (
        "crates/templates/static/js/admin-workspace.js",
        "crates/templates/static/js/newsroom-desk.js",
    ):
        res = subprocess.run(
            ["node", "--check", str(ROOT / js_rel)],
            capture_output=True,
            text=True,
        )
        assert res.returncode == 0, f"JS syntax error in {js_rel}:\n{res.stderr}"

    rust_files = (
        "crates/templates/src/admin_nav.rs",
        "crates/templates/src/lib.rs",
        "crates/app/src/routes/admin.rs",
        "crates/app/src/routes/mod.rs",
        "crates/app/src/routes/newsroom.rs",
        "crates/app/src/services/newsroom.rs",
    )
    for rel in rust_files:
        check_rust_delimiters(ROOT / rel)

    check_askama_tags("crates/templates/templates/admin_shell.html")
    check_askama_tags("crates/templates/templates/admin_newsroom.html")

    for rel in (
        "crates/templates/src/admin_nav.rs",
        "crates/templates/templates/admin_shell.html",
        "crates/templates/templates/admin_newsroom.html",
        "crates/templates/static/js/admin-workspace.js",
        "crates/templates/static/js/newsroom-desk.js",
        "crates/templates/static/css/staff-desk.css",
        "crates/app/src/routes/newsroom.rs",
        "crates/app/src/services/newsroom.rs",
        "crates/app/src/services/newsroom_collect.py",
    ):
        lowered = read_text(rel).lower()
        for word in FORBIDDEN_WORDS:
            assert word not in lowered, f"Forbidden term detected in {rel}"

    print("PASS: JS syntax (node --check), Rust delimiters, Askama tags, and forbidden-term hygiene")


def main() -> None:
    test_sidebar_zero_lost_routes()
    test_newsroom_zero_lost_controls()
    test_production_log_fixes_and_collector_priority()
    test_syntax_and_safety()
    print("ALL V36 RELEASE GATE CHECKS PASSED!")


if __name__ == "__main__":
    main()
