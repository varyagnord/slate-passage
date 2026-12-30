#!/usr/bin/env python3
"""Release Gate v44: Universal Offline RED Lab (GR-10), Closed-Loop Demand (GR-07),
and Flexible 0%/5% Author Commission Constructor (GR-05).
Includes real unit tests for lab/check.py security & isolation helpers."""

import io
import json
import os
import py_compile
import re
import stat
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "lab"))
import check as lab_check  # noqa: E402


def make_zip(entries: dict[str, bytes], symlinks: list[str] | None = None) -> bytes:
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for name, data in entries.items():
            zf.writestr(name, data)
        for link_name in symlinks or []:
            zi = zipfile.ZipInfo(link_name)
            zi.external_attr = (stat.S_IFLNK | 0o777) << 16
            zf.writestr(zi, "/etc/passwd")
    return buf.getvalue()


class TestRedLabUniversalSandbox(unittest.TestCase):
    def test_profile_and_tier_mapping(self):
        self.assertEqual(lab_check.profile_for_slug("strizh"), "strizh")
        self.assertEqual(lab_check.profile_for_slug("strizh-lite"), "strizh_lite")
        self.assertEqual(lab_check.profile_for_slug("my-seo-module"), "generic_ocmod")
        self.assertEqual(
            lab_check.detect_evidence_tier("strizh", True, "loopback_only"),
            "verified_deep",
        )
        self.assertEqual(
            lab_check.detect_evidence_tier("generic_ocmod", True, "loopback_only"),
            "generic_smoke",
        )
        self.assertEqual(
            lab_check.detect_evidence_tier("generic_ocmod", True, "unverified"),
            "not_applicable",
        )
        self.assertEqual(
            lab_check.detect_evidence_tier("generic_ocmod", False, "loopback_only"),
            "not_applicable",
        )

    def test_zero_egress_network_isolation_verifier(self):
        with tempfile.TemporaryDirectory() as td:
            net_dir = Path(td) / "net"
            net_dir.mkdir()
            (net_dir / "lo").mkdir()
            route_file = Path(td) / "route"
            route_file.write_text("Iface\tDestination\tGateway\n", encoding="utf-8")
            ok = lab_check.verify_network_isolation(net_dir, route_file)
            self.assertTrue(ok["ok"])
            self.assertEqual(ok["network_isolation"], "loopback_only")

            # Adding eth0 must fail isolation
            (net_dir / "eth0").mkdir()
            bad_iface = lab_check.verify_network_isolation(net_dir, route_file)
            self.assertFalse(bad_iface["ok"])
            self.assertEqual(bad_iface["network_isolation"], "unverified")

            # Removing eth0 but adding default gateway must fail isolation
            (net_dir / "eth0").rmdir()
            route_file.write_text(
                "Iface\tDestination\tGateway\nlo\t00000000\t0100A8C0\n",
                encoding="utf-8",
            )
            bad_gw = lab_check.verify_network_isolation(net_dir, route_file)
            self.assertFalse(bad_gw["ok"])

            route_file.unlink()
            self.assertFalse(lab_check.verify_network_isolation(net_dir, route_file)["ok"])

    def test_isolation_is_scoped_to_guest(self):
        runner = (ROOT / "lab/vm-run").read_text()
        unit = (ROOT / "lab/systemd/miro-lab@.service").read_text()
        command = next(line for line in runner.splitlines() if line.startswith("systemd-run "))
        for option in ("PrivateNetwork=yes", "RestrictAddressFamilies=AF_UNIX",
                       "MemoryMax=", "CPUQuota=", "qemu-system-x86_64", "-nic none"):
            self.assertIn(option, command)
        self.assertIn("RestrictAddressFamilies=AF_UNIX", unit)
        self.assertNotRegex(runner + unit, r"(?m)^[ \t]*(?:sudo )?(?:ip |nft |iptables |nmcli |systemctl )")

    def test_php_sandbox_ini_hardening(self):
        with tempfile.TemporaryDirectory() as td:
            ini = lab_check.write_php_sandbox_ini(Path(td))
            txt = ini.read_text(encoding="utf-8")
            self.assertIn("allow_url_fopen = Off", txt)
            self.assertIn("allow_url_include = Off", txt)
            self.assertIn("default_socket_timeout = 2", txt)
            self.assertIn("disable_functions = exec,shell_exec,system,passthru,popen,proc_open,pcntl_exec,dl", txt)

    def test_archive_safety_rejects_zip_slip_symlink_and_core_overwrite(self):
        with self.assertRaises(ValueError):
            lab_check.inspect_archive_safety(make_zip({"../evil.php": b"<?php"}))
        with self.assertRaises(ValueError):
            lab_check.inspect_archive_safety(make_zip({}, symlinks=["upload/link.php"]))
        with self.assertRaises(ValueError):
            lab_check.inspect_archive_safety(make_zip({"upload/index.php": b"<?php // overwrite"}))

    def test_archive_detection_oc3_oc4_and_xml(self):
        z3 = make_zip({
            "upload/admin/controller/extension/module/demo_seo.php": b"<?php",
            "install.xml": b"<modification><code>demo_seo</code></modification>",
        })
        m3 = lab_check.inspect_archive_safety(z3, oc="3")
        self.assertEqual(m3["format"], "oc3_zip")
        self.assertEqual(m3["extensions"], [("module", "demo_seo")])

        z4 = make_zip({
            "install.json": json.dumps({"code": "demo_pay", "name": "Demo Pay"}).encode(),
            "admin/controller/payment/demo_pay.php": b"<?php",
        })
        m4 = lab_check.inspect_archive_safety(z4, oc="4")
        self.assertEqual(m4["format"], "oc4")
        self.assertEqual(m4["package_code"], "demo_pay")
        self.assertEqual(m4["extensions"], [("payment", "demo_pay")])

        xml_mod = b"<?xml version='1.0'?><modification><code>quick_fix</code></modification>"
        mx = lab_check.inspect_archive_safety(xml_mod, oc="3")
        self.assertEqual(mx["format"], "ocmod_xml")
        self.assertEqual(mx["package_code"], "quick_fix")

    def test_manifest_validator_blocks_shell_and_unsafe_routes(self):
        good = json.dumps({
            "schema_version": 1,
            "smoke_routes": ["common/home", "product/category&path=20"],
            "screenshots": [{"route": "common/home", "selector": "#content .product-thumb", "name": "extra_1"}],
            "extension_type": "module",
            "extension_code": "demo_seo",
        }).encode()
        parsed = lab_check.validate_lab_manifest(good)
        self.assertEqual(len(parsed["smoke_routes"]), 2)
        self.assertEqual(parsed["screenshots"][0]["name"], "extra_1")

        # Unknown / command keys must be rejected
        for bad_obj in (
            {"command": "curl https://evil.test"},
            {"smoke_routes": ["common/home; rm -rf /"]},
            {"screenshots": [{"route": "common/home", "selector": "<script>alert(1)</script>"}]},
            {"extension_type": "shell"},
        ):
            with self.assertRaises(ValueError):
                lab_check.validate_lab_manifest(json.dumps(bad_obj).encode())

    def test_ocmod_log_outbound_and_leftover_parsers(self):
        ocmod = lab_check.parse_ocmod_log("FILE: catalog/a.php\nNOT FOUND - OPERATION SKIPPED\nERROR: bad xml\n")
        self.assertEqual(ocmod["not_found"], 1)
        self.assertEqual(lab_check.parse_ocmod_log("FILE: error.php\nCODE: $error = 1;")["errors"], 0)
        self.assertEqual(ocmod["errors"], 1)

        out = lab_check.scan_outbound_attempts(
            "Warning: file_get_contents(): https:// wrapper is disabled in the server configuration by allow_url_fopen=0\n"
            "Warning: shell_exec() has been disabled for security reasons\n"
        )
        self.assertEqual(len(out), 2)

        diff = lab_check.diff_uninstall_leftovers(
            {"index.php"},
            {"index.php", "system/storage/cache/x", "admin/controller/leftover.php"},
            {"oc_setting"},
            {"oc_setting", "oc_demo_leftover"},
        )
        self.assertEqual(diff["leftover_files_count"], 1)
        self.assertEqual(diff["leftover_tables"], ["oc_demo_leftover"])


class TestV44CodebaseAndMigrations(unittest.TestCase):
    def test_migrations_212_213_214_present_and_safe(self):
        migs = [
            "migrations/20261226000212_red_lab_universal_profile.sql",
            "migrations/20261226000213_demand_watch_loop.sql",
            "migrations/20261226000214_flexible_author_commissions.sql",
        ]
        for rel in migs:
            p = ROOT / rel
            self.assertTrue(p.exists(), f"Missing {rel}")
            txt = p.read_text(encoding="utf-8")
            self.assertIn("SET LOCAL lock_timeout", txt, rel)
            self.assertNotIn("escr" + "ow", txt.lower(), rel)

        # Verify 214 defaults match 10 sales / 30 000 RUB per module + 7% direct traffic
        m214 = (ROOT / migs[2]).read_text(encoding="utf-8")
        self.assertIn("DEFAULT 'per_module'", m214)
        self.assertIn("DEFAULT 10", m214)
        self.assertIn("DEFAULT 3000000", m214)
        self.assertIn("DEFAULT 700", m214)
        self.assertIn("idx_order_items_promo_zero_quota", m214)

    def test_python_files_compile(self):
        for rel in ("lab/check.py", "lab/screens.py", "lab/worker.py"):
            py_compile.compile(str(ROOT / rel), doraise=True)

    def test_gr10_rust_and_templates_wired(self):
        sb = (ROOT / "crates/app/src/routes/seller_bundle.rs").read_text(encoding="utf-8")
        self.assertIn("generic_ocmod", sb)
        self.assertIn("lab_rate_limited", sb)
        self.assertIn("superseded_by", sb)

        md = (ROOT / "crates/templates/templates/module_detail.html").read_text(encoding="utf-8")
        self.assertIn("lab_badge_label", md)
        self.assertIn("data-lab-tier", md)

    def test_gr07_closed_loop_demand_wired(self):
        eco = (ROOT / "crates/app/src/routes/ecosystem.rs").read_text(encoding="utf-8")
        self.assertIn("pub const DEMAND_TOPICS", eco)
        self.assertIn("pub async fn demand_unsubscribe_get", eco)
        self.assertIn("pub async fn demand_unsubscribe_post", eco)
        self.assertIn("pub async fn demand_watch_form", eco)

        ops = (ROOT / "crates/app/src/services/ops.rs").read_text(encoding="utf-8")
        self.assertIn("dispatch_demand_watch_alerts", ops)
        self.assertIn("FOR UPDATE OF w SKIP LOCKED", ops)
        self.assertIn("/demand/unsubscribe/", ops)

        cr = (ROOT / "crates/templates/templates/catalog_results.html").read_text(encoding="utf-8")
        self.assertIn('hx-post="/demand/watch"', cr)
        self.assertIn("152-ФЗ", cr)

        mod_rs = (ROOT / "crates/app/src/routes/mod.rs").read_text(encoding="utf-8")
        self.assertIn('"/demand/watch"', mod_rs)
        self.assertIn('"/demand/unsubscribe/{token}"', mod_rs)

    def test_gr05_flexible_commission_and_direct_traffic_wired(self):
        cc = (ROOT / "crates/app/src/routes/cloud_checkout.rs").read_text(encoding="utf-8")
        self.assertIn("pg_try_advisory_xact_lock(hashtextextended($1, 44))", cc)
        self.assertIn("miro_author_ref", cc)
        self.assertIn("direct_author_traffic_{direct_rate}bps", cc)
        self.assertIn("promo_zero_per_module_", cc)
        self.assertIn("referral_payout_capped", cc)

        gp = (ROOT / "crates/app/src/routes/growth_program.rs").read_text(encoding="utf-8")
        self.assertIn("pub async fn update_program50_terms", gp)
        self.assertIn("catalog_launch", gp)
        self.assertIn("3_000_000", gp)

        ap = (ROOT / "crates/templates/templates/admin_program50.html").read_text(encoding="utf-8")
        self.assertIn("promo_zero_sales_limit", ap)
        self.assertIn("promo_zero_gmv_cap_rub", ap)
        self.assertIn("direct_traffic_fee_bps", ap)
        self.assertIn("/admin/authors/program50/{{ s.id }}/update", ap)

        tariffs = (ROOT / "docs/legal/author-tariffs.md").read_text(encoding="utf-8")
        self.assertIn("Редакция № 2.4", tariffs)
        self.assertIn("первым 20 оплаченным продажам", tariffs)
        self.assertIn("60 000 рублей", tariffs)
        self.assertIn("первые 10 оплаченных продаж каждого модуля", tariffs)
        self.assertIn("30 000 рублей", tariffs)

    def test_no_forbidden_payment_terms_or_inline_handlers_in_new_templates(self):
        forbidden = ("escr" + "ow", "эск" + "роу")
        for rel in (
            "docs/agents/24-red-universal-demand-growth-v44.md",
            "docs/legal/author-tariffs.md",
            "crates/templates/templates/admin_program50.html",
            "crates/templates/templates/catalog_results.html",
            "crates/templates/templates/seller_activity.html",
            "crates/templates/templates/seller_lab.html",
            "crates/templates/templates/seller_product.html",
            "crates/templates/templates/module_detail.html",
        ):
            txt = (ROOT / rel).read_text(encoding="utf-8")
            low = txt.lower()
            for bad in forbidden:
                self.assertNotIn(bad, low, f"Forbidden term in {rel}")
            if rel.endswith(".html"):
                self.assertIsNone(re.search(r"\son(click|change|submit|input)=", txt, re.I), f"Inline handler in {rel}")


if __name__ == "__main__":
    unittest.main(verbosity=2)
