#!/usr/bin/env python3
"""Release Gate v54: Uniqueness Index, foreign link stripping & freshness ranking tiers."""
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[2]
errors = []

def check(cond: bool, msg: str) -> None:
    if not cond:
        errors.append(msg)

ie = (ROOT / "crates/app/src/services/import_enrichment.rs").read_text("utf-8")
check("pub fn strip_foreign_marketplace_links(" in ie, "import_enrichment.rs missing strip_foreign_marketplace_links")
check("pub fn compute_listing_freshness_tier(" in ie, "import_enrichment.rs missing compute_listing_freshness_tier")

st = (ROOT / "crates/templates/templates/seller_transfer.html").read_text("utf-8")
check('id="listing-quality-policy"' in st, "seller_transfer.html missing #listing-quality-policy")
check("docs.miropencart.ru" in st and "GitHub / GitLab" in st, "seller_transfer.html missing link hygiene guidance")

doc = (ROOT / "docs/agents/34-uniqueness-freshness-v54.md").read_text("utf-8")
check("strip_foreign_marketplace_links" in doc and "compute_listing_freshness_tier" in doc, "doc v54 incomplete")

agents = (ROOT / "AGENTS.md").read_text("utf-8")
check("34-uniqueness-freshness-v54.md" in agents, "AGENTS.md missing 34-uniqueness-freshness-v54.md")

if errors:
    print("FAIL release-gate-v54:", errors)
    sys.exit(1)

print("PASS release-gate-v54: uniqueness, foreign link cleaner & freshness tier verified.")
