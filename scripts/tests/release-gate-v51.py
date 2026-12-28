#!/usr/bin/env python3
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

def check(cond, msg):
    if not cond:
        raise AssertionError(f"v51 gate FAILED: {msg}")

tokens = json.loads((ROOT / "docs/design/design-tokens.json").read_text("utf-8"))
check(tokens["version"] == "1.3.0", "design-tokens.json must be v1.3.0")
check(tokens["colors"]["surface_warm"].upper() == "#FFEDE0", "surface_warm must be #FFEDE0")
check(tokens["colors"]["accent_warm"].upper() == "#FF5E2B", "accent_warm must be #FF5E2B")

peach = next((p for p in tokens["admin_theme_presets"] if p["id"] == "cobalt_peach"), None)
check(peach is not None and peach["favorite"] is True, "cobalt_peach must be favorite")
check(peach["tokens"]["surface_warm"].upper() == "#FFEDE0", "cobalt_peach surface_warm must be #FFEDE0")
check(peach["tokens"]["accent_warm"].upper() == "#FF5E2B", "cobalt_peach accent_warm must be #FF5E2B")

home = (ROOT / "crates/templates/templates/home.html").read_text("utf-8")
check("RED-лаборатор" not in home, "home.html must not expose internal RED-lab codename")
check("Проверяем модули, устанавливая на стенды" in home, "home.html must show buyer-clear check #01")
check("hero-peach-backdrop.avif" in home, "home.html must embed branded Hero backdrop")

backdrop = ROOT / "crates/templates/static/brand/hero-peach-backdrop.avif"
check(backdrop.exists() and 0 < backdrop.stat().st_size <= 120_000, "hero-peach-backdrop.avif must exist")

newyear = (backdrop.parent / "newyear.avif").read_bytes()
check(b"auxl" in newyear and b"urn:mpeg:mpegB:cicp:systems:auxiliary:alpha" in newyear,
      "newyear.avif must retain its auxiliary alpha image")

brand_rs = (ROOT / "crates/templates/src/brand.rs").read_text("utf-8")
check('"#FFEDE0"' in brand_rs and '"#FF5E2B"' in brand_rs, "brand.rs defaults must use vivid peach")
check('"cobalt_peach"' in brand_rs, "brand.rs default preset must be cobalt_peach")

app_css = (ROOT / "crates/templates/static/css/app.css").read_text("utf-8")
check("--surface-warm: #FFEDE0;" in app_css, "app.css must set vivid peach --surface-warm")
check("--accent-warm: #FF5E2B;" in app_css, "app.css must set vivid peach --accent-warm")

print("OK: release-gate-v51 passed cleanly.")
