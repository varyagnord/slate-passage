#!/usr/bin/env python3
"""Release gate v58: Native <dialog> Documentation Image Lightbox & Zoom."""
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
errors = []

def check(cond, msg):
    if not cond:
        errors.append(msg)

js_path = ROOT / "crates/templates/static/js/docs-lightbox.js"
css_path = ROOT / "crates/templates/static/css/app.css"
docs_page_js = ROOT / "crates/templates/static/js/docs-page.js"
docs_tpl = ROOT / "crates/templates/templates/docs_portal.html"
blog_tpl = ROOT / "crates/templates/templates/blog_article.html"
forum_tpl = ROOT / "crates/templates/templates/forum_topic.html"
doc_file = ROOT / "docs/agents/38-docs-image-lightbox-v58.md"
agents_file = ROOT / "AGENTS.md"

for p in [js_path, css_path, docs_page_js, docs_tpl, blog_tpl, forum_tpl, doc_file, agents_file]:
    check(p.exists(), f"Missing required file: {p.relative_to(ROOT)}")

if not errors:
    js = js_path.read_text(encoding="utf-8")
    css = css_path.read_text(encoding="utf-8")
    dp = docs_page_js.read_text(encoding="utf-8")

    # Core JS best practices & security
    check("showModal()" in js, "docs-lightbox.js must use native <dialog>.showModal()")
    check("data-no-zoom" in js, "docs-lightbox.js must honor data-no-zoom exclusions")
    check("MIN_DIMENSION = 120" in js, "docs-lightbox.js must exclude icons < 120px")
    check("SAFE_RASTER_DATA_RE" in js and "isSafeUrl" in js, "docs-lightbox.js must validate safe URL schemes")
    check("ctrlKey" in js and "metaKey" in js, "docs-lightbox.js must bypass Ctrl/Cmd clicks")
    check("ArrowRight" in js and "ArrowLeft" in js, "docs-lightbox.js must support ArrowLeft/ArrowRight gallery navigation")
    check("htmx:after:swap" in js, "docs-lightbox.js must survive HTMX 4 swaps")
    check("onclick=" not in js, "docs-lightbox.js must not inject inline onclick handlers (strict CSP)")
    check("target = '_blank'" in js or 'target="_blank"' in js or "openOrig.target = '_blank'" in js, "docs-lightbox.js must provide Open Original link")
    check("noopener noreferrer" in js, "Open Original link must set rel=noopener noreferrer")

    # CSS best practices
    check("dialog.doc-lightbox::backdrop" in css, "app.css must style dialog.doc-lightbox::backdrop")
    check("@starting-style" in css, "app.css must use @starting-style animation for dialog.doc-lightbox")
    check("prefers-reduced-motion: no-preference" in css, "app.css must respect prefers-reduced-motion")
    check("cursor: zoom-in" in css, "app.css must apply cursor: zoom-in on zoomable doc images")
    check("min-height: 2.75rem" in css and "min-width: 2.75rem" in css, "app.css lightbox buttons must meet 44x44px touch target minimum")

    # Wiring
    check("__miroDocLightbox?.enhance" in dp, "docs-page.js must call window.__miroDocLightbox?.enhance")
    for tpl in [docs_tpl, blog_tpl, forum_tpl]:
        txt = tpl.read_text(encoding="utf-8")
        check("docs-lightbox.js" in txt, f"{tpl.name} must load docs-lightbox.js")

    check("38-docs-image-lightbox-v58.md" in agents_file.read_text(encoding="utf-8"), "AGENTS.md must reference 38-docs-image-lightbox-v58.md")

if errors:
    print("FAIL release-gate-v58:")
    for e in errors:
        print(" -", e)
    sys.exit(1)

print("PASS release-gate-v58 (native <dialog> lightbox, zoom/pan, HTMX 4 delegation, strict CSP, a11y)")
