#!/usr/bin/env python3
"""Release gate v57: Daily OSS Autopilot (migration 223, 4-tier demand waterfall, MAX review link, CSP-clean UI)."""
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
errors = []

def check(cond, msg):
    if not cond:
        errors.append(msg)

mig = ROOT / "migrations/20261228000223_oss_daily_autopilot_v57.sql"
check(mig.is_file(), "Missing migration 20261228000223_oss_daily_autopilot_v57.sql")
if mig.is_file():
    sql = mig.read_text(encoding="utf-8")
    for tbl in (
        "oss_autopilot_settings",
        "oss_demand_signal_cache",
        "oss_autopilot_drafts",
        "oss_autopilot_runs",
        "oss_repo_blocklist",
    ):
        check(f"CREATE TABLE IF NOT EXISTS {tbl}" in sql, f"Missing table {tbl} in migration 223")
    check("skipped_no_quality_match" in sql, "Missing skipped_no_quality_match outcome in migration 223")

svc = ROOT / "crates/app/src/services/oss_autopilot.rs"
check(svc.is_file(), "Missing crates/app/src/services/oss_autopilot.rs")
if svc.is_file():
    st = svc.read_text(encoding="utf-8")
    for sym in (
        "select_next_topic",
        "score_github_candidate",
        "fetch_yandex_suggest",
        "fetch_packagist_opencart",
        "fetch_wordstat_top_requests",
        "notify_admins_via_max",
        "run_scheduler",
        "pg_try_advisory_lock",
        "YANDEX_WORDSTAT_API_KEY",
    ):
        check(sym in st, f"Missing {sym} in oss_autopilot.rs")

main_rs = (ROOT / "crates/app/src/main.rs").read_text(encoding="utf-8")
check("services::oss_autopilot::run_scheduler" in main_rs, "oss_autopilot::run_scheduler not spawned in main.rs")

routes_mod = (ROOT / "crates/app/src/routes/mod.rs").read_text(encoding="utf-8")
for route in (
    "/admin/oss-curator/autopilot/settings",
    "/admin/oss-curator/autopilot/run-now",
    "/admin/oss-curator/autopilot/drafts/{id}/publish",
    "/admin/oss-curator/autopilot/drafts/{id}/reject",
):
    check(route in routes_mod, f"Missing route {route} in routes/mod.rs")

tpl = (ROOT / "crates/templates/templates/admin_oss_curator.html").read_text(encoding="utf-8")
check("oss-autopilot-panel" in tpl, "Missing #oss-autopilot-panel in admin_oss_curator.html")
check("onclick=" not in tpl.lower(), "Inline onclick= violates strict CSP in admin_oss_curator.html")

env_ex = (ROOT / ".env.example").read_text(encoding="utf-8")
check("YANDEX_WORDSTAT_API_KEY=" in env_ex, "Missing YANDEX_WORDSTAT_API_KEY in .env.example")
check("GITHUB_TOKEN=" in env_ex, "Missing GITHUB_TOKEN in .env.example")

check((ROOT / "crates/templates/static/brand/oss-schema-jsonld.jpg").is_file(), "Missing oss-schema-jsonld.jpg")
check((ROOT / "crates/templates/static/brand/oss-webp-optimizer.jpg").is_file(), "Missing oss-webp-optimizer.jpg")
check((ROOT / "docs/agents/37-oss-daily-autopilot-v57.md").is_file(), "Missing v57 agent doc")

if errors:
    print("FAIL release-gate-v57:")
    for e in errors:
        print(" -", e)
    sys.exit(1)

print("PASS release-gate-v57: Daily OSS Autopilot (migration 223, 4-tier waterfall, MAX review link, CSP-clean)")
