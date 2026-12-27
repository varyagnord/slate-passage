#!/usr/bin/env python3
"""Release Gate v50: Single-row Header + Command Palette Search + Editorial Shelf + Distraction-Free Checkout."""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]
errors = []


def check(cond: bool, msg: str) -> None:
    if not cond:
        errors.append(msg)


def read_rel(rel: str) -> str:
    p = ROOT / rel
    if not p.exists():
        errors.append(f"Missing file: {rel}")
        return ""
    return p.read_text(encoding="utf-8")


# 1. base.html: Option 1 trigger + native <dialog> Command Palette + Distraction-Free Checkout + strict CSP
base = read_rel("crates/templates/templates/base.html")
check("is_checkout_flow" in base, "base.html missing is_checkout_flow check")
check("checkout-trust-note" in base, "base.html missing .checkout-trust-note")
check('data-search-open' in base and 'header-search-trigger' in base, "base.html missing architectural search trigger")
check('<dialog id="site-search-palette"' in base and 'data-search-palette' in base, "base.html missing <dialog data-search-palette>")
check("palette-module-search" in base, "base.html missing palette-module-search inside dialog")
check("onclick=" not in base.lower(), "base.html violates CSP with inline onclick=")

# 2. search.rs + module_search.html + module-search.js: Blog in suggestions + exact RUB kopecks
sr = read_rel("crates/app/src/routes/search.rs")
check("async fn blog_results(" in sr, "search.rs missing blog_results()")
check('"blog":blog' in sr, "search.rs missing blog field in suggest_all JSON")
check("blog_enabled," in sr, "search.rs missing blog_enabled in cache key")

ms_tpl = read_rel("crates/templates/templates/module_search.html")
check("data-search-blog=" in ms_tpl, "module_search.html missing data-search-blog attribute")

ms_js = read_rel("crates/templates/static/js/module-search.js")
check("results.blog?.length" in ms_js, "module-search.js missing blog group rendering")
check("kopecks % 100 === 0 ? 0 : 2" in ms_js, "module-search.js missing exact RUB kopecks formatter")
check("dialog[data-search-palette]" in ms_js, "module-search.js missing Command Palette shortcut handling")

nav_js = read_rel("crates/templates/static/js/navigation.js")
check("openSearchPalette" in nav_js and "data-search-open" in nav_js, "navigation.js missing Command Palette wiring")

# 3. Editorial Shelf: Rust structs, Moka L1 + try_join! loader, home.html & growth.css
lib_rs = read_rel("crates/templates/src/lib.rs")
check("pub struct HomeBlogItem" in lib_rs and "pub struct HomeNewsItem" in lib_rs, "templates/src/lib.rs missing HomeBlogItem/HomeNewsItem")
check("pub blog_posts: Vec<HomeBlogItem>" in lib_rs and "pub news_items: Vec<HomeNewsItem>" in lib_rs, "HomeTemplate missing editorial fields")

cat_rs = read_rel("crates/app/src/routes/catalog.rs")
check("async fn load_home_editorial(" in cat_rs, "catalog.rs missing load_home_editorial()")
check("home:editorial:" in cat_rs, "catalog.rs missing Moka cache key for home:editorial")
check(cat_rs.count("blog_posts") >= 3 and cat_rs.count("news_items") >= 3, "catalog.rs missing editorial fields on all HomeTemplate instances")

home = read_rel("crates/templates/templates/home.html")
check('class="home-editorial-shelf"' in home, "home.html missing .home-editorial-shelf")
check('class="home-blog-feature"' in home and 'class="home-news-panel"' in home, "home.html missing blog feature + news panel")

growth = read_rel("crates/templates/static/css/growth.css")
check(".home-editorial-grid{" in growth and ".home-blog-feature{" in growth and ".home-news-panel{" in growth, "growth.css missing editorial shelf styles")

# 4. Checkout 3 fixes
cart_html = read_rel("crates/templates/templates/cart_checkout.html")
check('class="inline-legal-link"' in cart_html, "cart_checkout.html missing .inline-legal-link fix")
check('class="checkout-pay-method"' in cart_html, "cart_checkout.html missing .checkout-pay-method fix")

cart_js = read_rel("crates/templates/static/js/cart-checkout.js")
check("n % 100 === 0 ? 0 : 2" in cart_js, "cart-checkout.js missing exact kopecks formatter")

app_css = read_rel("crates/templates/static/css/app.css")
check(".header-search-trigger{" in app_css and "dialog.search-palette{" in app_css, "app.css missing trigger/palette styles")
check(".inline-legal-link{" in app_css and ".checkout-pay-method{" in app_css, "app.css missing checkout polish styles")

# 5. Global hygiene: zero hx-disabled-elt & zero forbidden payment brands
for rel in (
    "crates/templates/templates/base.html",
    "crates/templates/templates/home.html",
    "crates/templates/templates/cart_checkout.html",
    "crates/templates/static/css/app.css",
    "crates/templates/static/css/growth.css",
    "crates/app/src/routes/search.rs",
    "docs/agents/30-header-palette-editorial-v50.md",
):
    txt = read_rel(rel)
    check("hx-disabled-elt" not in txt, f"{rel} contains deprecated hx-disabled-elt")
    check(not re.search(r"yookassa|юkassa|robokassa|paykeeper", txt, re.I), f"{rel} contains forbidden legacy payment brand")

# 6. Docs & AGENTS.md updated
agents = read_rel("AGENTS.md")
check("30-header-palette-editorial-v50.md" in agents, "AGENTS.md missing link to 30-header-palette-editorial-v50.md")

if errors:
    print("FAIL release-gate-v50:")
    for e in errors:
        print("  -", e)
    sys.exit(1)

print("PASS release-gate-v50: single-row header, Command Palette + Blog search, Editorial Shelf, Distraction-Free Checkout & CSP verified.")
