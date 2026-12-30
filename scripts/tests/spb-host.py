"""Offline recovery template checks. No systemd, network or payment calls."""
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest

host = runpy.run_path(str(Path(__file__).resolve().parents[2] / "ops/spb/host/render.py"))
params = ["192.168.201.0/24", "zen_" + "x" * 64, "auto-" + "0" * 24]


class Recovery(unittest.TestCase):
    def test_roundtrip(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work) / "snapshot"
            host['render'](*params, root)
            self.assertEqual(len([p for p in root.rglob('*') if p.is_file()]), 9)
            for name in host["FILES"].values():
                path = root / name
                if name.startswith("usr/"):
                    self.assertEqual(path.stat().st_mode & 0o777, 0o600)
                    subprocess.run(["bash", "-n", path], check=True)
            caddy = (root / "etc/caddy/miropencart.caddy").read_text()
            self.assertIn(params[1], caddy)
            self.assertIn(params[2], caddy)
            self.assertIn("IP=192.168.201.4", (root / "etc/containers/systemd/miropencart.container").read_text())
            with self.assertRaises(FileExistsError):
                host["render"](*params, root)

    def test_bad_values(self):
        with tempfile.TemporaryDirectory() as work:
            for i, bad in enumerate(["0.0.0.0/0", "zen_" + "a"*64 + "\nimport *", "../tmp"]):
                with self.subTest(field=i), self.assertRaises(ValueError):
                    values = params.copy()
                    values[i] = bad
                    host["render"](*values, Path(work) / "snapshot")


if __name__ == "__main__":
    unittest.main()
