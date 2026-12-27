#!/usr/bin/env python3
"""Release Gate v52: Enterprise Exchange Split (/exchange feed vs /exchange/new composer)."""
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


# 1. Route & redirect wiring
mod_rs = read_rel("crates/app/src/routes/mod.rs")
check('.route("/exchange/new", get(exchange::new_task_page))' in mod_rs, "routes/mod.rs missing /exchange/new route")

cust_rs = read_rel("crates/app/src/routes/customer.rs")
check('"/exchange/new"' in cust_rs, "routes/customer.rs missing /exchange/new return target")

# 2. Templates & handlers
ex_tpl_rs = read_rel("crates/templates/src/exchange.rs")
check("pub struct ExchangeNewTemplate" in ex_tpl_rs, "templates/src/exchange.rs missing ExchangeNewTemplate")
check("pub active_query: String" in ex_tpl_rs and "pub active_sort: String" in ex_tpl_rs, "ExchangeIndexTemplate missing query/sort fields")

ex_route = read_rel("crates/app/src/routes/exchange.rs")
check("pub async fn new_task_page(" in ex_route, "routes/exchange.rs missing new_task_page()")
check("fn format_oc_label(" in ex_route and "fn format_php_label(" in ex_route, "routes/exchange.rs missing explicit OC/PHP label formatters")
check("resolve_task_prefill(" in ex_route, "routes/exchange.rs missing resolve_task_prefill()")

# 3. Feed separation & enterprise UX
feed_html = read_rel("crates/templates/templates/exchange.html")
check('id="exchange-create-form"' not in feed_html, "exchange.html must NOT embed always-open create form")
check("/exchange/new" in feed_html, "exchange.html must link to /exchange/new")
check("exchange-hero" in feed_html and "exchange-avatar" in feed_html, "exchange.html missing v52 hero/avatar styles")
check('name="q"' in feed_html and 'name="sort"' in feed_html, "exchange.html missing search/sort controls")

new_html = read_rel("crates/templates/templates/exchange_new.html")
check('id="exchange-create-form"' in new_html, "exchange_new.html missing create form")
check("exchange-num-input" in new_html, "exchange_new.html missing clean numeric inputs")
check("АЛЬФА - ИТ" in new_html, "exchange_new.html missing calm legal billing note")
check("без банковского резерва" not in new_html.lower(), "exchange_new.html still has high-friction payment disclaimer")

# 4. CSS tokens & strict hygiene
app_css = read_rel("crates/templates/static/css/app.css")
check(".exchange-hero{" in app_css and ".exchange-avatar{" in app_css and ".exchange-num-input{" in app_css, "app.css missing v52 .exchange-* classes")

for rel in (
    "crates/templates/templates/exchange.html",
    "crates/templates/templates/exchange_new.html",
    "crates/app/src/routes/exchange.rs",
    "docs/agents/32-exchange-ux-v52.md",
):
    txt = read_rel(rel)
    check("onclick=" not in txt.lower(), f"{rel} violates CSP with inline onclick=")
    check("hx-disabled-elt" not in txt, f"{rel} uses deprecated hx-disabled-elt")
    check(not re.search(r"yookassa|юkassa|robokassa|paykeeper", txt, re.I), f"{rel} mentions forbidden payment brand")

# 5. Docs linked
agents = read_rel("AGENTS.md")
check("32-exchange-ux-v52.md" in agents, "AGENTS.md missing link to 32-exchange-ux-v52.md")

if errors:
    print("FAIL release-gate-v52:")
    for e in errors:
        print("  -", e)
    sys.exit(1)

print("PASS release-gate-v52: /exchange feed separated from /exchange/new composer, v1.3.0 styling, explicit OC/PHP labels, CSP clean.")
