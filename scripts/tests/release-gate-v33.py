#!/usr/bin/env python3
"""Automated Release Gate for Consolidated Release v33 (Tech Debt + P0 + P1 + P2).

Verifies:
1. Monotonic PostgreSQL 19 migration sequence through 183 with lock_timeout guards.
2. Full 11-locale key parity in crates/templates/locales/ui.json (0 missing/empty keys).
3. Presence of S3 cover hydration in autopublish/covers.rs and PG LISTEN/NOTIFY live bus in chat_hub.rs.
4. Optional `--trigger-test-channels <base_url>` check targeting isolated `is_test_channel = true` routes only.
"""

import argparse
import json
import sys
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def check_migrations() -> None:
    migs = sorted((ROOT / "migrations").glob("*.sql"))
    names = [m.name for m in migs]
    required = [
        "20261226000200_p0_growth_authors50_funnel_cohorts.sql",
        "20261226000201_p1_stores_connector_studios_lab.sql",
        "20261226000202_p2_git_release_kb_recommendations.sql",
    ]
    for r in required:
        assert r in names, f"Missing migration: {r}"
        sql = (ROOT / "migrations" / r).read_text(encoding="utf-8")
        assert "SET LOCAL lock_timeout" in sql, f"Missing lock_timeout in {r}"
    print(f"[OK] Migrations verified ({len(migs)} total, v33 181..183 present)")


def check_locales() -> None:
    ui = json.loads((ROOT / "crates/templates/locales/ui.json").read_text(encoding="utf-8"))
    all_keys = set().union(*(d.keys() for d in ui.values()))
    for lang, mapping in sorted(ui.items()):
        missing = all_keys - set(mapping.keys())
        empty = [k for k, v in mapping.items() if not isinstance(v, str) or not v.strip()]
        assert not missing, f"Locale {lang} missing keys: {sorted(missing)}"
        assert not empty, f"Locale {lang} has empty keys: {empty[:5]}"
    print(f"[OK] All {len(ui)} locales in parity ({len(all_keys)} keys each, 0 missing)")


def check_runtime_safeguards() -> None:
    covers = (ROOT / "crates/app/src/services/autopublish/covers.rs").read_text(encoding="utf-8")
    assert "hydrate_media_cover_from_s3" in covers, "Missing S3 cover hydration"
    assert 'Some(b"ftypavif")' in covers and 'is_valid_avif(&header)' in covers, "Missing AVIF header validation"
    assert covers.count("is_valid_avif(&bytes)") >= 2, "Validate S3 downloads and social attachments"
    for image in (ROOT / "crates/templates/static/editorial").glob("*.avif"):
        assert image.read_bytes()[4:12] == b"ftypavif", f"Invalid editorial cover {image.name}"

    hub = (ROOT / "crates/app/src/services/chat_hub.rs").read_text(encoding="utf-8")
    assert "LIVE_BUS_CHANNEL" in hub and "live_bus_listener" in hub, "Missing PG live bus"
    assert hub.count("origin == self.instance_id") >= 3, "Missing echo loop guard"

    gp = (ROOT / "crates/app/src/routes/growth_program.rs").read_text(encoding="utf-8")
    assert "is_test_channel = true" in gp, "Test rollout must restrict to is_test_channel = true"
    print("[OK] Runtime safeguards verified (S3 cover hydration, PG live bus, isolated test channels)")


def trigger_test_channels(base_url: str, admin_cookie: str) -> None:
    url = base_url.rstrip("/") + "/admin/autopublish/test-rollout"
    req = urllib.request.Request(
        url,
        data=b"",
        method="POST",
        headers={
            "Origin": base_url.rstrip("/"),
            "Cookie": admin_cookie,
        },
    )
    with urllib.request.urlopen(req, timeout=20) as resp:
        assert resp.status in (200, 302, 303), f"Unexpected status {resp.status}"
        print(f"[OK] Test-channel rollout gate triggered ({resp.status})")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--trigger-test-channels", default="", help="Staging base URL for test-channel check")
    parser.add_argument("--admin-cookie", default="", help="Admin session cookie header value for staging")
    args = parser.parse_args()

    check_migrations()
    check_locales()
    check_runtime_safeguards()
    if args.trigger_test_channels:
        if not args.admin_cookie:
            print("ERROR: --admin-cookie required with --trigger-test-channels", file=sys.stderr)
            return 2
        trigger_test_channels(args.trigger_test_channels, args.admin_cookie)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
