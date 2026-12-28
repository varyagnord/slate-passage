#!/usr/bin/env python3
"""Release Gate v56 — Curated Open-Source Free Catalog, SPDX Gate, Featured Guard & Claim/Opt-out."""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[2]
errors = []

def require(cond: bool, msg: str) -> None:
    if not cond:
        errors.append(msg)

mig = ROOT / "migrations/20261228000222_curated_oss_catalog_v56.sql"
require(mig.exists(), "Missing migration 222")
if mig.exists():
    txt = mig.read_text(encoding="utf-8")
    for needle in [
        "origin_kind",
        "module_oss_origins",
        "oss_claim_requests",
        "enforce_curated_oss_module_policy",
        "NEW.is_featured := FALSE",
        "NEW.price_kopecks := 0",
        "idx_oss_claims_pending",
    ]:
        require(needle in txt, f"Migration 222 missing {needle}")

svc = ROOT / "crates/app/src/services/oss_curator.rs"
require(svc.exists(), "Missing services/oss_curator.rs")
if svc.exists():
    txt = svc.read_text(encoding="utf-8")
    for needle in [
        "ALLOWED_SPDX_LICENSES",
        "validate_upstream_repo_url",
        "validate_spdx_license",
        "audit_oss_candidate",
        "generate_claim_token",
        "is_eligible_for_featured_shelf",
        "link_policy::strip_disallowed_links",
    ]:
        require(needle in txt, f"services/oss_curator.rs missing {needle}")

require("pub mod oss_curator;" in (ROOT / "crates/app/src/services/mod.rs").read_text(encoding="utf-8"), "services/mod.rs missing oss_curator")

route = ROOT / "crates/app/src/routes/oss_curator.rs"
require(route.exists(), "Missing routes/oss_curator.rs")
rm = (ROOT / "crates/app/src/routes/mod.rs").read_text(encoding="utf-8")
for needle in [
    "pub mod oss_curator;",
    "/admin/oss-curator",
    "/admin/oss-curator/check",
    "/admin/oss-curator/publish",
    "/admin/oss-curator/claims/{id}/decide",
    "/module/{slug}/oss-claim",
]:
    require(needle in rm, f"routes/mod.rs missing {needle}")

nav = (ROOT / "crates/templates/src/admin_nav.rs").read_text(encoding="utf-8")
require("/admin/oss-curator" in nav, "admin_nav.rs missing /admin/oss-curator")

tmpl_admin = ROOT / "crates/templates/templates/admin_oss_curator.html"
require(tmpl_admin.exists(), "Missing admin_oss_curator.html")
if tmpl_admin.exists():
    txt = tmpl_admin.read_text(encoding="utf-8")
    require("onclick=" not in txt.lower(), "CSP violation: inline onclick= in admin_oss_curator.html")
    require("/admin/oss-curator/publish" in txt, "admin_oss_curator.html missing publish action")

tmpl_mod = (ROOT / "crates/templates/templates/module_detail.html").read_text(encoding="utf-8")
require('id="oss-attribution-panel"' in tmpl_mod, "module_detail.html missing #oss-attribution-panel")
require('rel="noopener noreferrer ugc nofollow"' in tmpl_mod, "module_detail.html missing ugc nofollow on upstream link")
require("/oss-claim" in tmpl_mod, "module_detail.html missing /oss-claim form")
require("onclick=" not in tmpl_mod.lower(), "CSP violation: inline onclick= in module_detail.html")

for img in ["oss-yml-feed.jpg", "oss-telegram-alerts.jpg"]:
    p = ROOT / "crates/templates/static/brand" / img
    require(p.exists() and p.stat().st_size > 10_000, f"Missing brand cover {img}")

doc = ROOT / "docs/agents/36-curated-oss-catalog-v56.md"
require(doc.exists(), "Missing docs/agents/36-curated-oss-catalog-v56.md")
require("36-curated-oss-catalog-v56.md" in (ROOT / "AGENTS.md").read_text(encoding="utf-8"), "AGENTS.md missing v56 doc link")

if errors:
    print("FAIL v56 gate:")
    for e in errors:
        print(" -", e)
    sys.exit(1)

print("PASS: release-gate-v56 (Curated OSS Catalog, SPDX Gate, Featured Guard, Claim/Opt-out, CSP, Assets)")
