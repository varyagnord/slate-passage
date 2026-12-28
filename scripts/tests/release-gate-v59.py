#!/usr/bin/env python3
"""Release Gate v59 — Storefront Cards Redesign, Vivid Peach Band, HTMX 4 & SSE."""
import os, re, subprocess, sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
errors = []

def check(cond: bool, msg: str) -> None:
    if not cond:
        errors.append(msg)

def read(rel: str) -> str:
    p = ROOT / rel
    if not p.exists():
        errors.append(f"Missing required file: {rel}")
        return ""
    return p.read_text(encoding="utf-8")

cards = read("crates/templates/templates/module_cards.html")
check("aspect-[16/10]" in cards, "module_cards.html must use unified aspect-[16/10]")
check("card-media-ambient" in cards and "card-media-fg" in cards, "module_cards.html missing adaptive ambient cover layers")
check("storefront-card--on-peach" in cards, "module_cards.html missing crisp white card on peach modifier")
check("bg-(--surface-warm)" not in cards, "module_cards.html must not fill individual cards with solid --surface-warm")
check("line-clamp-3" in cards, "module_cards.html must clamp summary to 3 lines for uniform card height")
check("after:inset-0" not in cards, "module_cards.html must not block text selection with after:inset-0")
check("data-cart-add=" in cards and "card-action-bar" in cards, "module_cards.html missing Quick-Cart F-pattern footer")
check("is_catalog && loop.index > 9" in cards, "module_cards.html lost homepage cv-auto-card guard")
check("onclick=" not in cards.lower() and "style=" not in cards.lower(), "module_cards.html violates strict CSP")

home = read("crates/templates/templates/home.html")
check('class="storefront-newest-band"' in home, "home.html missing .storefront-newest-band on Newest Releases")
check('hx-target="#featured-shelf-cards"' in home and 'hx-swap="outerMorph transition:true"' in home, "home.html missing HTMX 4 outerMorph shelf tabs")
check('id="storefront-live-banner"' in home and 'data-sse-storefront' in home, "home.html missing SSE live update banner")
check('hx-get="{{ ""|locale_prefix }}/catalog/newest?limit=12"' in home, "home.html missing HTMX 4 load-more newest button")
check("onclick=" not in home.lower(), "home.html violates CSP with onclick=")

shelf_tpl = read("crates/templates/templates/partials/home_shelf.html")
newest_tpl = read("crates/templates/templates/partials/newest_more.html")
check('id="featured-shelf-cards"' in shelf_tpl, "partials/home_shelf.html missing #featured-shelf-cards")
check('id="newest-shelf-cards"' in newest_tpl, "partials/newest_more.html missing #newest-shelf-cards")

lib_rs = read("crates/templates/src/lib.rs")
check("pub struct HomeShelfPartialTemplate" in lib_rs and "pub struct NewestMorePartialTemplate" in lib_rs, "templates/src/lib.rs missing v59 partial templates")

catalog_rs = read("crates/app/src/routes/catalog.rs")
check("load_module_cards(&st_cards, None, None, 12, None, &lang_cards, None)" in catalog_rs, "catalog.rs home() must fetch 12 newest before dedupe")
check("newest_modules.truncate(6);" in catalog_rs, "catalog.rs home() must truncate newest_modules to balanced 6")
check("storefront_home_etag(" in catalog_rs and "StatusCode::NOT_MODIFIED" in catalog_rs, "catalog.rs missing weak ETag / 304 Not Modified on home()")
check("pub async fn home_shelf_partial(" in catalog_rs, "catalog.rs missing home_shelf_partial")
check("pub async fn home_newest_partial(" in catalog_rs, "catalog.rs missing home_newest_partial")
check("pub async fn storefront_sse(" in catalog_rs and "KeepAlive::new()" in catalog_rs, "catalog.rs missing storefront_sse SSE stream")

mod_rs = read("crates/app/src/routes/mod.rs")
check('"/catalog/shelf"' in mod_rs and '"/catalog/newest"' in mod_rs and '"/sse/storefront"' in mod_rs, "routes/mod.rs missing v59 routes")

chat_hub = read("crates/app/src/services/chat_hub.rs")
check("pub enum StorefrontEvent" in chat_hub and "pub fn subscribe_storefront(" in chat_hub and "pub fn publish_storefront(" in chat_hub, "chat_hub.rs missing StorefrontEvent broadcast channel")
check("CartSync {" in chat_hub, "chat_hub.rs missing UserLiveEvent::CartSync")

app_css = read("crates/templates/static/css/app.css")
check(".storefront-newest-band{" in app_css and ".card-media-ambient{" in app_css and ".card-cta-btn.is-in-cart{" in app_css, "app.css missing v59 card/backdrop styles")
fav_css = read("crates/templates/static/css/favorites.css")
check("backdrop-filter: blur(8px);" in fav_css and "width: 44px;" in fav_css, "favorites.css missing 44px frosted glass .fav-cover")

basket_js = read("crates/templates/static/js/basket.js")
check("querySelectorAll('[data-cart-add]')" in basket_js, "basket.js must support multi-card [data-cart-add]")
check("BroadcastChannel('miro-storefront-sync:' + (document.body?.dataset.liveScope" in basket_js and "isRemoteUpdate" in basket_js, "basket.js missing BroadcastChannel sync with isRemoteUpdate guard")
check("htmx:after:swap" in basket_js, "basket.js missing htmx:after:swap re-draw")

live_hub = read("crates/templates/static/js/live-hub.js")
check("new EventSource('/sse/storefront')" in live_hub and "document.hidden" in live_hub, "live-hub.js missing visibility-aware /sse/storefront EventSource")
check("miro:cart-sync" in live_hub, "live-hub.js missing cart_sync WS dispatch")

for js_rel in ("crates/templates/static/js/basket.js", "crates/templates/static/js/live-hub.js"):
    res = subprocess.run(["node", "--check", str(ROOT / js_rel)], capture_output=True, text=True)
    check(res.returncode == 0, f"node --check failed for {js_rel}: {res.stderr.strip()}")

check((ROOT / "docs/agents/39-storefront-cards-htmx4-sse-v59.md").exists(), "Missing docs/agents/39-storefront-cards-htmx4-sse-v59.md")
agents = read("AGENTS.md")
check("39-storefront-cards-htmx4-sse-v59.md" in agents, "AGENTS.md missing link to 39-storefront-cards-htmx4-sse-v59.md")

if errors:
    print("FAIL release-gate-v59:")
    for e in errors:
        print(" -", e)
    sys.exit(1)
print("PASS release-gate-v59: storefront cards, Vivid Peach band, HTMX 4, ETag/304 & SSE verified.")
