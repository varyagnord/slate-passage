#!/usr/bin/env python3
"""Release Gate v49: Variant A Architectural Hero + Homepage Ghost Card & Consent Bar Polish."""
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


# 1. home.html Variant A Hero structure & strict CSP
home = read_rel("crates/templates/templates/home.html")
check(bool(re.search(r'class="[^"]*\bhero-eyebrow\b', home)), "home.html missing .hero-eyebrow")
check('class="task-search-divider"' in home, "home.html missing .task-search-divider")
check(bool(re.search(r'class="[^"]*\btask-search-submit\b', home)), "home.html missing .task-search-submit")
check('class="tasks-sep"' in home, "home.html missing .tasks-sep category separator")
check('class="hero-aside-head"' in home, "home.html missing .hero-aside-head")
check('class="hero-trust-num"' in home, "home.html missing .hero-trust-num editorial numbers")
check("01</span>" in home and "04</span>" in home, "home.html missing 01..04 buyer proof items")
check('form="task-form"' in home, "home.html lost form='task-form' on hero search controls")
check('class="hero-author-note"' not in home, "home.html still mixes seller CTA (.hero-author-note) inside buyer hero")
check("onclick=" not in home.lower(), "home.html violates CSP with inline onclick=")
# Only JSON-LD <script type="application/ld+json"> is allowed; zero executable inline <script>
non_ld_scripts = [
    m.group(0)
    for m in re.finditer(r"<script\b[^>]*>", home, re.I)
    if 'application/ld+json' not in m.group(0).lower()
]
check(not non_ld_scripts, f"home.html violates CSP with executable <script>: {non_ld_scripts}")

# 2. growth.css Variant A architectural tokens, nested radius math & responsive stacking
growth = read_rel("crates/templates/static/css/growth.css")
check("var(--surface-warm)" in growth and ".growth-hero{" in growth, "growth.css missing warm architectural hero stage")
check("border-radius:calc(var(--brand-radius) + 6px)" in growth, "growth.css missing architectural hero container radius")
check(".task-search-divider{" in growth, "growth.css missing .task-search-divider rule")
check(".task-search-submit{" in growth and "border-radius:9px" in growth, "growth.css missing nested radius (9px) on .task-search-submit")
check(".hero-aside-head{" in growth and ".hero-trust-num{" in growth, "growth.css missing buyer proof panel styles")
check("@media(max-width:960px)" in growth and "@media(max-width:850px)" in growth, "growth.css missing responsive breakpoints")
check(".tasks-sep{display:none}" in growth, "growth.css missing .tasks-sep{display:none} for <=420px 2-col grid")

# 3. module_cards.html homepage ghost card fix
cards = read_rel("crates/templates/templates/module_cards.html")
check("is_catalog && loop.index > 9" in cards, "module_cards.html missing homepage cv-auto-card fix (is_catalog && loop.index > 9)")
check("if loop.index > 3 %}cv-auto-card" not in cards, "module_cards.html still applies cv-auto-card from loop.index > 3")

# 4. app.css tightened consent-bar
app_css = read_rel("crates/templates/static/css/app.css")
check("min(36rem,calc(100vw - 14.5rem))" in app_css, "app.css missing tightened .consent-bar width")

# 5. Global hygiene: zero HTMX 2 hx-disabled-elt & zero forbidden payment brands in edited templates
for rel in (
    "crates/templates/templates/home.html",
    "crates/templates/templates/module_cards.html",
    "crates/templates/static/css/growth.css",
    "crates/templates/static/css/app.css",
    "docs/agents/29-hero-architectural-v49.md",
):
    txt = read_rel(rel)
    check("hx-disabled-elt" not in txt, f"{rel} contains deprecated hx-disabled-elt")
    check(not re.search(r"yookassa|юkassa|robokassa|paykeeper", txt, re.I), f"{rel} contains forbidden legacy payment brand")

# 6. Docs & AGENTS.md updated
agents = read_rel("AGENTS.md")
check("29-hero-architectural-v49.md" in agents, "AGENTS.md missing link to 29-hero-architectural-v49.md")
check((ROOT / "docs/agents/29-hero-architectural-v49.md").exists(), "Missing docs/agents/29-hero-architectural-v49.md")

if errors:
    print("FAIL release-gate-v49:")
    for e in errors:
        print("  -", e)
    sys.exit(1)

print("PASS release-gate-v49: all Variant A Hero, cv-auto-card, consent-bar, CSP & hygiene checks succeeded.")
