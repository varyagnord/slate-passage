#!/usr/bin/env python3
"""The v58 reader and the storefront must use a single native gallery."""
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
templates = ROOT / "crates/templates/templates"
assets = ROOT / "crates/templates/static"
js = (assets / "js/image-gallery.js").read_text()
css = (assets / "css/image-gallery.css").read_text()
viewer = (templates / "image_gallery.html").read_text()
errors = []


def check(ok, error):
    if not ok:
        errors.append(error)


for token in (
    "showModal()", "data-no-zoom", "MIN_DIMENSION = 120", "imageURL(", "url.protocol",
    "ctrlKey", "metaKey", "ArrowRight", "ArrowLeft", "htmx:after:swap",
    "htmx:history:restore", "miro:frames", "preventScroll", "pointercancel",
):
    check(token in js, f"Missing gallery behavior: {token}")
for token in ("innerHTML", "onclick=", "insertAdjacentHTML", "eval("):
    check(token not in js, f"Unsafe gallery operation: {token}")
for token in ('<dialog ', 'target="_blank"', 'rel="noopener noreferrer"', 'data-gallery-retry',
              'aria-live="polite"', 'data-gallery-close', 'image-gallery.js'):
    check(token in viewer, f"Missing shared dialog feature: {token}")
for token in (".gallery-lightbox::backdrop", "prefers-reduced-motion: no-preference",
              "cursor: zoom-in", "width: 2.75rem", "height: 2.75rem"):
    check(token in css, f"Missing gallery style: {token}")
for name in ("docs_portal", "blog_article", "forum_topic", "module_detail", "news",
             "exchange_task", "legal_page", "home"):
    html = (templates / f"{name}.html").read_text()
    check(html.count('include "image_gallery.html"') == 1, f"{name}: include one shared dialog")
    check("image-gallery.css" in html and "docs-lightbox.js" not in html, f"{name}: shared assets")
    if name != "home":
        check("data-gallery-content" in html, f"{name}: mark reading area")
    else:
        check('<template id="chat-gallery">' in html, "Chat must load gallery on demand")
check('id="doc-page-shell" hx-history-elt' in (templates / "docs_portal.html").read_text(),
      "HTMX history must restore the chapter without replacing the viewer")
check("data-gallery-content" in (templates / "forum_discussion.html").read_text(),
      "Forum replies must be separate albums")
check('galleryContent' in (assets / "js/community-chat.js").read_text(), "Missing chat attachments")
check("38-docs-image-lightbox-v58.md" in (ROOT / "AGENTS.md").read_text(), "Missing gallery guide")
check((ROOT / "docs/agents/38-docs-image-lightbox-v58.md").is_file(), "Missing gallery guide file")
if errors:
    raise SystemExit("\n".join(errors))
print("PASS v58: shared viewer, scoped albums, direct links, CSP, HTMX and keyboard controls")
