#!/usr/bin/env python3
"""Release Gate v53: Cookie badge artwork & editorial blog covers."""
from pathlib import Path
import sys
ROOT = Path(__file__).resolve().parents[2]
errors = []
def check(cond, msg):
    if not cond: errors.append(msg)
for fn in ("cookie-badge.avif", "blog-cover-php-avif.avif", "blog-cover-54fz-agency.avif"):
    p = ROOT / "crates/templates/static/brand" / fn
    check(p.exists() and 0 < p.stat().st_size < 80_000 and p.read_bytes()[4:12] == b"ftypavif", f"Missing asset: {fn}")
base = (ROOT / "crates/templates/templates/base.html").read_text("utf-8")
check("cookie-badge.avif" in base and "consent-bar-cookie" in base, "base.html missing cookie badge")
home = (ROOT / "crates/templates/templates/home.html").read_text("utf-8")
check("blog-cover-php-avif.avif" in home and "blog-cover-54fz-agency.avif" in home, "home.html missing blog covers")
check(".consent-bar-cookie{" in (ROOT / "crates/templates/static/css/app.css").read_text("utf-8"), "app.css missing .consent-bar-cookie")
check(".home-blog-cover{" in (ROOT / "crates/templates/static/css/growth.css").read_text("utf-8"), "growth.css missing .home-blog-cover")
check("33-visual-media-v53.md" in (ROOT / "AGENTS.md").read_text("utf-8"), "AGENTS.md missing doc")
if errors:
    print("FAIL release-gate-v53:", errors)
    sys.exit(1)
print("PASS release-gate-v53: cookie artwork and blog covers verified.")
