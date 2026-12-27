#!/usr/bin/env python3
"""Release gate v55: 5-layer outbound link policy guard & public template audit."""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
lp = ROOT / "crates/app/src/services/link_policy.rs"
mod_rs = ROOT / "crates/app/src/services/mod.rs"
ie = ROOT / "crates/app/src/services/import_enrichment.rs"
mig = ROOT / "migrations/20261227000218_outbound_link_policy_v55.sql"
doc = ROOT / "docs/agents/35-link-policy-guard-v55.md"

for p in (lp, mod_rs, ie, mig, doc):
    assert p.exists(), f"Missing {p}"

lp_txt = lp.read_text(encoding="utf-8")
for marker in (
    "COMPETITOR_DOMAINS",
    "FILE_HOST_DOMAINS",
    "SHORTENER_DOMAINS",
    "ALLOWED_DOMAINS",
    "is_safe_public_probe_host",
    "sanitize_html_outbound_links",
    "strip_disallowed_links",
    "normalize_obfuscated_dots",
    "#[cfg(test)]",
    "rsplit('@')",
):
    assert marker in lp_txt, f"link_policy.rs missing {marker}"

assert "pub mod link_policy;" in mod_rs.read_text(encoding="utf-8")
assert "link_policy::strip_disallowed_links" in ie.read_text(encoding="utf-8")
assert "CREATE TABLE IF NOT EXISTS outbound_link_probe_cache" in mig.read_text(encoding="utf-8")

# Scan public Askama HTML templates for any leaked competitor / shortener / file-host URLs
forbidden_re = re.compile(
    r"https?://(?:[a-z0-9-]+\.)*(?:liveopencart\.(?:ru|com)|prodelo\.biz|"
    r"opencartforum\.(?:com|ru)|disk\.yandex\.(?:ru|com)|yadi\.sk|"
    r"drive\.google\.com|mega\.nz|dropbox\.com|clck\.ru|vk\.cc|bit\.ly|tinyurl\.com)",
    re.I,
)
tmpl_dir = ROOT / "crates/templates/templates"
leaks = []
for html in sorted(tmpl_dir.rglob("*.html")):
    txt = html.read_text(encoding="utf-8", errors="ignore")
    for m in forbidden_re.finditer(txt):
        leaks.append((str(html.relative_to(ROOT)), m.group(0)))

assert not leaks, f"Forbidden outbound links found in public templates: {leaks}"

# These wiring checks complement the Rust tests. Declaring a helper alone is
# insufficient; a detached worker or a dead render path must fail this gate.
src = ROOT / "crates/app/src"
assert "services::link_policy::worker(" in (src / "main.rs").read_text()
assert "link_policy::render_with_policy(" in (src / "routes/catalog.rs").read_text()
assert "strip_foreign_marketplace_links" in (src / "routes/media.rs").read_text()
assert "clean_listing_html(" in (src / "routes/seller_products.rs").read_text()
for name in ("catalog", "search"):
    assert "coalesce(lp.weight,100)" in (src / f"routes/{name}.rs").read_text()
for guard in ("resolve_to_addrs(", ".no_proxy()", ".https_only(true)", "redirect::Policy::none()", "SKIP LOCKED", "AND lease=$2"):
    assert guard in lp_txt, guard
print("release-gate-v55: OK (link policy, migration, worker, card and ranking integration)")
