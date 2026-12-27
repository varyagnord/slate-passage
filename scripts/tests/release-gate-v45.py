#!/usr/bin/env python3
"""Offline release gate v45: sealed watermark key vault, global paid-module mode, and HTMX 4 forensic card."""
import pathlib
import re
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]


class ReleaseGateV45(unittest.TestCase):
    def test_migration_215_schema(self):
        mig = (ROOT / "migrations/20261226000215_watermark_admin_keys_v45.sql").read_text("utf-8")
        for needle in (
            "CREATE TABLE IF NOT EXISTS site_watermark_settings",
            "active_key_enc BYTEA",
            "enforce_all_paid BOOLEAN",
            "default_new_modules BOOLEAN",
            "CREATE TABLE IF NOT EXISTS site_watermark_key_history",
            "ALTER COLUMN module_id DROP NOT NULL",
        ):
            self.assertIn(needle, mig)

    def test_watermark_service_key_history_and_vault(self):
        aw = (ROOT / "crates/app/src/services/archive_watermark.rs").read_text("utf-8")
        for needle in (
            "WM_KEY_VAULT_AAD",
            "pub async fn load_runtime",
            "pub async fn generate_and_seal_key",
            "pub async fn import_and_seal_key",
            "pub async fn save_policy",
            "pub fn watermark_zip_bytes_with_key",
            "pub fn inspect_leaked_zip_with_keys",
            "key_rotation_preserves_old_archive_attribution_via_key_history",
        ):
            self.assertIn(needle, aw)

    def test_routes_and_owner_guards(self):
        rmod = (ROOT / "crates/app/src/routes/mod.rs").read_text("utf-8")
        for route in (
            '"/admin/security/watermark"',
            '"/admin/security/watermark/generate"',
            '"/admin/security/watermark/import"',
            '"/admin/security/watermark/policy"',
            '"/admin/security/watermark/enable-all"',
            '"/admin/security/watermark/inspect"',
        ):
            self.assertIn(route, rmod)

        lh = (ROOT / "crates/app/src/routes/licensing_hub.rs").read_text("utf-8")
        self.assertGreaterEqual(lh.count("actor.user_id != OWNER"), 6)
        self.assertIn("WatermarkInspectResultTemplate", lh)
        self.assertIn("AdminWatermarkTemplate", lh)
        self.assertNotIn("actor.username", lh)

    def test_csp_clean_templates_and_js(self):
        for rel in (
            "crates/templates/templates/admin_watermark.html",
            "crates/templates/templates/watermark_inspect_result.html",
            "crates/templates/templates/seller_integrations.html",
        ):
            html = (ROOT / rel).read_text("utf-8")
            self.assertNotIn("onclick=", html, f"Inline onclick forbidden by CSP in {rel}")
            self.assertNotIn("style=", html, f"Inline style forbidden by CSP in {rel}")
            self.assertEqual(len(re.findall(r"\{%\s*if\b", html)), len(re.findall(r"\{%\s*endif\s*%\}", html)), rel)
            self.assertEqual(len(re.findall(r"\{%\s*for\b", html)), len(re.findall(r"\{%\s*endfor\s*%\}", html)), rel)

        js = ROOT / "crates/templates/static/js/integration-view.js"
        r = subprocess.run(["node", "--check", str(js)], capture_output=True, text=True)
        self.assertEqual(r.returncode, 0, r.stderr)

    def test_downloads_safe_fallback_and_global_enforce(self):
        dl = (ROOT / "crates/app/src/routes/downloads.rs").read_text("utf-8")
        self.assertTrue("load_runtime_cached(&state)" in dl or "load_runtime(&state.db)" in dl)
        self.assertIn("watermark_enabled || rt.enforce_all_paid", dl)
        self.assertIn("watermark_zip_bytes_with_key", dl)

    def test_sql_placeholder_bind_parity_and_struct_fields(self):
        for rel in (
            "crates/app/src/services/archive_watermark.rs",
            "crates/app/src/routes/licensing_hub.rs",
            "crates/app/src/routes/seller_integrations.rs",
            "crates/app/src/routes/downloads.rs",
            "crates/app/src/routes/seller_products.rs",
        ):
            txt = (ROOT / rel).read_text("utf-8")
            for m in re.finditer(r'sqlx::query(?:_as|_scalar)?(?:::<[^>]+>)?\s*\(\s*"((?:[^"\\]|\\.)*)"', txt, re.S):
                sql = m.group(1)
                ps = {int(n) for n in re.findall(r"\$(\d+)", sql)}
                max_p = max(ps) if ps else 0
                tail = txt[m.end():m.end()+2500]
                end_m = re.search(r"\.(?:fetch_one|fetch_optional|fetch_all|execute)\s*\(", tail)
                if end_m:
                    binds = len(re.findall(r"\.bind\s*\(", tail[:end_m.start()]))
                    self.assertEqual(max_p, binds, f"SQL bind mismatch in {rel}: max=${max_p} binds={binds}")


if __name__ == "__main__":
    unittest.main(verbosity=2)
