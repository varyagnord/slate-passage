"""Run inside the disposable offline VM. Never trusts the host or external networks."""

import io
import json
import os
import posixpath
import re
import secrets
import shutil
import stat
import subprocess as sp
import threading
import time
import xml.etree.ElementTree as ET
import zipfile
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlparse

try:
    import requests
except ImportError:  # Allows importing pure helpers on host during unit tests
    requests = None

MAX_ARCHIVE_UNCOMPRESSED = 128 * 1024 * 1024
ALLOWED_EXTENSION_TYPES = (
    "module",
    "payment",
    "shipping",
    "total",
    "feed",
    "analytics",
    "captcha",
    "dashboard",
    "report",
    "fraud",
    "currency",
    "theme",
)
ROUTE_RE = re.compile(r"^[a-z0-9_./-]+(?:&[a-z0-9_=-]+)*$")
SHOT_NAME_RE = re.compile(r"^extra_[1-4]$")
PHP_SANDBOX_INI = (
    "; Mir OpenCart RED Lab zero-egress & sandbox hardening\n"
    "allow_url_fopen = Off\n"
    "allow_url_include = Off\n"
    "default_socket_timeout = 2\n"
    "disable_functions = exec,shell_exec,system,passthru,popen,proc_open,pcntl_exec,dl\n"
    "display_errors = Off\n"
    "log_errors = On\n"
    "error_log = /tmp/php.log\n"
)
OUTBOUND_PATTERNS = (
    re.compile(r"allow_url_fopen", re.I),
    re.compile(r"Network is unreachable", re.I),
    re.compile(r"Could not resolve host", re.I),
    re.compile(r"Failed to connect to", re.I),
    re.compile(r"Connection refused.*:(80|443|587|465|25)", re.I),
    re.compile(r"fsockopen\s*\(.*disabled|stream_socket_client", re.I),
    re.compile(r"curl_exec|curl_multi_exec.*(?:could not resolve|unreachable|timed out)", re.I),
    re.compile(r"has been disabled for security reasons", re.I),
)


def profile_for_slug(slug: str) -> str:
    if slug == "strizh":
        return "strizh"
    if slug == "strizh-lite":
        return "strizh_lite"
    return "generic_ocmod"


def detect_evidence_tier(profile: str, passed: bool, network_isolation: str) -> str:
    if not passed or network_isolation != "loopback_only":
        return "not_applicable"
    if profile in ("strizh", "strizh_lite"):
        return "verified_deep"
    return "generic_smoke"


def verify_network_isolation(
    sys_net_dir: str | Path = "/sys/class/net",
    route_path: str | Path = "/proc/net/route",
) -> dict:
    """Confirm guest has ONLY loopback interface and zero default/external routes."""
    net_dir = Path(sys_net_dir)
    if not net_dir.exists():
        return {"ok": False, "network_isolation": "unverified", "interfaces": [], "gateways": []}
    interfaces = sorted(p.name for p in net_dir.iterdir())
    gateways = []
    rpath = Path(route_path)
    routes = rpath.read_text(errors="replace").splitlines() if rpath.is_file() else []
    if not routes or routes[0].split()[:3] != ["Iface", "Destination", "Gateway"]:
        gateways.append("missing route evidence")
    else:
        lines = routes[1:]
        for line in lines:
            parts = line.split()
            if len(parts) < 3:
                gateways.append("malformed route")
                continue
            iface, dest, gw = parts[0], parts[1], parts[2]
            if iface != "lo" or dest == "00000000" or gw != "00000000":
                gateways.append(f"{iface}:{dest}:{gw}")
    ok = interfaces == ["lo"] and not gateways
    return {
        "ok": ok,
        "network_isolation": "loopback_only" if ok else "unverified",
        "interfaces": interfaces,
        "gateways": gateways,
    }


def write_php_sandbox_ini(root_path: Path) -> Path:
    conf_dir = root_path / "usr/local/etc/php/conf.d"
    conf_dir.mkdir(parents=True, exist_ok=True)
    ini_path = conf_dir / "zz-sandbox.ini"
    ini_path.write_text(PHP_SANDBOX_INI, encoding="utf-8")
    return ini_path


def validate_lab_manifest(raw_bytes: bytes) -> dict:
    """Validate optional safe declarative miro-lab.json (routes & CSS selectors only, zero shell)."""
    if len(raw_bytes) > 16384:
        raise ValueError("miro-lab.json exceeds 16 KiB limit")
    data = json.loads(raw_bytes.decode("utf-8"))
    if not isinstance(data, dict):
        raise ValueError("miro-lab.json must be a JSON object")
    allowed_top = {"schema_version", "smoke_routes", "screenshots", "extension_type", "extension_code"}
    unknown = set(data.keys()) - allowed_top
    if unknown:
        raise ValueError(f"Unsupported keys in miro-lab.json: {sorted(unknown)}")
    smoke_routes = []
    for item in data.get("smoke_routes", []):
        if not isinstance(item, str) or len(item) > 120 or not ROUTE_RE.fullmatch(item):
            raise ValueError(f"Unsafe smoke route in miro-lab.json: {item!r}")
        smoke_routes.append(item)
    if len(smoke_routes) > 6:
        raise ValueError("Too many smoke_routes (max 6)")

    screenshots = []
    for idx, item in enumerate(data.get("screenshots", [])):
        if not isinstance(item, dict):
            raise ValueError("Each screenshot entry must be an object")
        if set(item.keys()) - {"route", "selector", "name"}:
            raise ValueError("Unsupported key in screenshot entry")
        route = item.get("route", "")
        selector = item.get("selector", "")
        name = item.get("name", f"extra_{idx + 1}")
        if not isinstance(route, str) or not ROUTE_RE.fullmatch(route) or len(route) > 120:
            raise ValueError(f"Unsafe screenshot route: {route!r}")
        if selector:
            if (
                not isinstance(selector, str)
                or len(selector) > 120
                or any(bad in selector.lower() for bad in ("<script", "javascript:", "expression("))
            ):
                raise ValueError(f"Unsafe CSS selector: {selector!r}")
        if not isinstance(name, str) or not SHOT_NAME_RE.fullmatch(name):
            name = f"extra_{idx + 1}"
        screenshots.append({"route": route, "selector": selector, "name": name})
    if len(screenshots) > 4:
        raise ValueError("Too many screenshots (max 4)")

    ext_type = data.get("extension_type")
    if ext_type is not None and ext_type not in ALLOWED_EXTENSION_TYPES:
        raise ValueError(f"Unsupported extension_type: {ext_type!r}")
    ext_code = data.get("extension_code")
    if ext_code is not None and (
        not isinstance(ext_code, str) or not re.fullmatch(r"[a-z0-9_]{2,64}", ext_code)
    ):
        raise ValueError(f"Unsafe extension_code: {ext_code!r}")

    return {
        "smoke_routes": smoke_routes,
        "screenshots": screenshots,
        "extension_type": ext_type,
        "extension_code": ext_code,
    }


def _is_safe_zip_member(name: str) -> bool:
    if not name or name.startswith("/") or name.startswith("\\") or chr(0) in name:
        return False
    norm = posixpath.normpath(name.replace("\\", "/"))
    if norm == ".." or norm.startswith("../") or "/../" in norm:
        return False
    return True


def inspect_archive_safety(data: bytes, oc: str = "3", max_bytes: int = MAX_ARCHIVE_UNCOMPRESSED) -> dict:
    """Inspect third-party OCMOD archive for Zip Slip, symlinks, size cap, structure & metadata."""
    stripped = data.lstrip()
    if stripped.startswith(b"<?xml") or stripped.startswith(b"<modification"):
        try:
            root_xml = ET.fromstring(data.decode("utf-8", errors="replace"))
        except ET.ParseError as exc:
            raise ValueError(f"Invalid OCMOD XML: {exc}") from exc
        code_el = root_xml.find("code")
        code = (code_el.text or "").strip() if code_el is not None else "ocmod_xml"
        code = re.sub(r"[^a-z0-9_]", "_", code.lower())[:48] or "ocmod_xml"
        return {
            "format": "ocmod_xml",
            "package_code": code,
            "extensions": [],
            "has_install_xml": True,
            "has_install_json": False,
            "manifest": None,
            "file_count": 1,
            "uncompressed_bytes": len(data),
            "core_overwrites": [],
        }

    if not zipfile.is_zipfile(io.BytesIO(data)):
        raise ValueError("Archive is neither valid ZIP nor OCMOD XML")

    total_size = 0
    names = []
    extensions = []
    has_install_xml = False
    has_install_json = False
    install_json_data = None
    manifest = None
    core_overwrites = []

    core_guard = {
        "upload/index.php",
        "upload/admin/index.php",
        "upload/config.php",
        "upload/admin/config.php",
        "upload/system/startup.php",
        "index.php",
        "admin/index.php",
        "config.php",
        "admin/config.php",
    }

    with zipfile.ZipFile(io.BytesIO(data)) as zf:
        for info in zf.infolist():
            if not _is_safe_zip_member(info.filename):
                raise ValueError(f"Unsafe archive path (Zip Slip): {info.filename!r}")
            mode = (info.external_attr >> 16) & 0xFFFF
            if stat.S_ISLNK(mode):
                raise ValueError(f"Symlink entry forbidden in archive: {info.filename!r}")
            total_size += info.file_size
            if total_size > max_bytes:
                raise ValueError("Archive exceeds 128 MiB uncompressed cap")
            if info.is_dir():
                continue
            fname = info.filename.replace("\\", "/")
            names.append(fname)
            if fname in core_guard:
                core_overwrites.append(fname)
            if fname in ("install.xml", "upload/install.xml") or fname.endswith(".ocmod.xml"):
                has_install_xml = True
            if fname == "install.json":
                has_install_json = True
                try:
                    install_json_data = json.loads(zf.read(info).decode("utf-8"))
                except Exception as exc:
                    raise ValueError(f"Invalid install.json: {exc}") from exc
            if fname == "miro-lab.json":
                manifest = validate_lab_manifest(zf.read(info))

            m4 = re.match(
                r"^admin/controller/(" + "|".join(ALLOWED_EXTENSION_TYPES) + r")/([a-z0-9_]+)\.php$",
                fname,
            )
            if m4:
                extensions.append((m4.group(1), m4.group(2)))
            m3 = re.match(
                r"^upload/admin/controller/extension/(" + "|".join(ALLOWED_EXTENSION_TYPES) + r")/([a-z0-9_]+)\.php$",
                fname,
            )
            if m3:
                extensions.append((m3.group(1), m3.group(2)))

    if core_overwrites:
        raise ValueError(f"Archive attempts to overwrite OpenCart core files: {core_overwrites}")

    if has_install_json or oc == "4":
        fmt = "oc4"
        raw_code = ""
        if isinstance(install_json_data, dict):
            raw_code = str(install_json_data.get("code") or install_json_data.get("name") or "")
        pkg_code = re.sub(r"[^a-z0-9_]", "_", raw_code.lower()).strip("_")[:48]
        if not pkg_code and extensions:
            pkg_code = extensions[0][1]
        if not pkg_code:
            pkg_code = "third_party_ext"
    elif any(n.startswith("upload/") for n in names) or has_install_xml:
        fmt = "oc23_zip" if oc == "23" else "oc3_zip"
        pkg_code = extensions[0][1] if extensions else "third_party_mod"
    else:
        fmt = "unsupported"
        pkg_code = "unknown"

    dedup_exts = []
    seen = set()
    for pair in extensions:
        if pair not in seen:
            seen.add(pair)
            dedup_exts.append(pair)
    if manifest and manifest.get("extension_type") and manifest.get("extension_code"):
        pair = (manifest["extension_type"], manifest["extension_code"])
        if pair not in seen:
            dedup_exts.insert(0, pair)

    return {
        "format": fmt,
        "package_code": pkg_code,
        "extensions": dedup_exts,
        "has_install_xml": has_install_xml,
        "has_install_json": has_install_json,
        "manifest": manifest,
        "file_count": len(names),
        "uncompressed_bytes": total_size,
        "core_overwrites": core_overwrites,
    }


def parse_ocmod_log(text: str) -> dict:
    """Count OCMOD NOT FOUND / ERROR entries after modification/refresh."""
    not_found = 0
    errors = 0
    for line in text.splitlines():
        upper = line.upper()
        if "NOT FOUND" in upper:
            not_found += 1
        # OCMOD logs include FILE: .../error.php and literal CODE: lines.
        # Only count diagnostics, allowing a timestamp from the CMS logger.
        if re.match(r"^\s*(?:[0-9:/ .-]+)?(?:\[)?(?:PHP )?(?:FATAL(?: ERROR)?|ERROR)\b", upper):
            errors += 1
    return {"not_found": not_found, "errors": errors}


def scan_outbound_attempts(log_text: str) -> list[str]:
    """Detect attempted outbound network or blocked shell-exec calls in PHP/web logs."""
    found = []
    for line in log_text.splitlines():
        for rx in OUTBOUND_PATTERNS:
            if rx.search(line):
                snippet = line.strip()[:220]
                if snippet and snippet not in found:
                    found.append(snippet)
                break
        if len(found) >= 20:
            break
    return found


def diff_uninstall_leftovers(
    before_files: set[str],
    after_files: set[str],
    before_tables: set[str],
    after_tables: set[str],
) -> dict:
    """Identify files and DB tables remaining after module uninstall (excluding caches/logs)."""
    ignore_prefixes = (
        "system/storage/cache/",
        "system/storage/logs/",
        "system/storage/session/",
        "system/storage/modification/",
        "image/cache/",
    )
    leftover_files = sorted(
        f
        for f in (after_files - before_files)
        if not any(f.startswith(pfx) for pfx in ignore_prefixes)
    )
    leftover_tables = sorted(after_tables - before_tables)
    return {
        "leftover_files_count": len(leftover_files),
        "leftover_files_sample": leftover_files[:20],
        "leftover_tables": leftover_tables[:30],
    }


def _snapshot_files(shop_path: Path) -> set[str]:
    out_set = set()
    for p in shop_path.rglob("*"):
        if p.is_file():
            try:
                out_set.add(p.relative_to(shop_path).as_posix())
            except ValueError:
                pass
    return out_set


def _run_vm():
    job = json.loads(Path("job.json").read_text())
    oc = job["oc"]
    assert oc in ("23", "3", "4")
    slug = job["slug"]
    profile = job.get("profile") or profile_for_slug(slug)
    lite = profile == "strizh_lite" or slug == "strizh-lite"
    is_generic = profile == "generic_ocmod"
    pkg = "strizh_lite" if lite else "wellsoft_social_login"
    mod = "strizh_lite" if lite else "social_login"
    out = Path("/tmp/results")
    out.mkdir(exist_ok=True)
    root = Path(f"/php{oc}")
    shop = root / "shop"
    base = "http://127.0.0.1:8080/"
    php = ["chroot", "--userspec=65534:65534", str(root), "/usr/local/bin/php"]
    pw = secrets.token_hex(7)
    http = requests.Session()
    http.trust_env = False
    auth = {}
    phase = "init"
    report = {
        "oc": oc,
        "slug": slug,
        "profile": profile,
        "scenario": job["scenario"],
        "passed": False,
        "evidence_tier": "not_applicable",
        "network_isolation": "unverified",
        "ocmod_not_found_count": 0,
        "ocmod_error_count": 0,
        "leftover_tables": [],
        "leftover_files_count": 0,
        "latency_ratio": None,
        "outbound_attempts": [],
        "js_console_errors": [],
        "steps": [],
    }

    def done(text):
        print("OK:", text, flush=True)
        report["steps"].append(text)

    def run(*cmd):
        p = sp.run(cmd, stdout=sp.PIPE, stderr=sp.STDOUT, text=True)
        if p.returncode:
            raise RuntimeError(f"{cmd[0]} failed: {p.stdout[-400:]}")
        return p.stdout

    def sql(query):
        return run("mariadb", "-N", "-B", "shop", "-e", query).strip()

    def db_tables():
        raw = sql("SHOW TABLES")
        return {line.strip() for line in raw.splitlines() if line.strip()}

    def url(route, **extra):
        q = {"route": route, **auth, **extra}
        return base + "admin/index.php?" + urlencode(q)

    def request(target, **kw):
        r = http.request("POST" if ("data" in kw or "files" in kw) else "GET", target, timeout=25, **kw)
        if r.status_code >= 400:
            raise RuntimeError(f"HTTP {r.status_code} on {target}")
        return r

    def decode(r):
        data = r.json()
        if data == []:
            return {}
        if data.get("error"):
            raise RuntimeError(f"OpenCart error: {data['error']}")
        return data

    def smoke(extra_routes=None):
        routes = [
            "common/home",
            "product/product&product_id=40",
            "checkout/cart",
            "checkout/checkout",
            "account/login",
        ]
        for er in (extra_routes or []):
            if er not in routes:
                routes.append(er)
        t0 = time.monotonic()
        for route in routes:
            r = request(base + "index.php?route=" + route)
            low = r.text.lower()
            assert (
                len(r.content) > 900
                and "</html>" in low
                and "fatal error" not in low
                and "parse error" not in low
                and "uncaught exception" not in low
                and "uncaught error" not in low
            ), (route, len(r.content), r.text[:160])
        dash = request(url("common/dashboard"))
        assert "logout" in dash.text and "dashboard" in dash.text
        elapsed = time.monotonic() - t0
        done("storefront, product, cart, checkout, account, admin")
        return elapsed

    def chain(link):
        for _ in range(24):
            row = decode(request(link.replace("&amp;", "&")))
            link = row.get("next")
            if not link:
                return
        raise ValueError("installer timeout")

    def baseline():
        nonlocal auth, phase
        phase = "network_check"
        net = verify_network_isolation()
        report["network_isolation"] = net["network_isolation"]
        assert net["ok"], f"Zero-egress isolation check failed: {net}"
        done("zero-egress network isolation verified (loopback_only)")

        phase = "baseline"
        if shop.exists():
            shutil.rmtree(shop)
        with zipfile.ZipFile("/run/cms/oc" + oc + ".zip") as z:
            for entry in z.infolist():
                if entry.is_dir() or "upload/" not in entry.filename:
                    continue
                dest = shop / entry.filename.split("upload/", 1)[1]
                assert dest.resolve().is_relative_to(shop)
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(z.read(entry))
        for f in ("config.php", "admin/config.php"):
            (shop / f).touch()
        for f in ("cache", "logs", "session", "modification", "upload", "download"):
            (shop / "system/storage" / f).mkdir(exist_ok=True, parents=True)
        (root / "bin").mkdir(exist_ok=True)
        for binary in ["sh", "chmod", "rm", "mkdir", "cp"]:
            shutil.copy("/bin/busybox", root / "bin" / binary)
        for device in ("null", "random", "urandom"):
            target = root / "dev" / device
            if not target.exists():
                target.touch()
            run("mount", "--bind", "/dev/" + device, str(target))
        run("chmod", "1777", str(root / "tmp"))
        run("chown", "-R", "65534:65534", str(shop))
        if oc == "23":
            shutil.copy("/run/cms/libmcrypt.so.4", root / "lib/x86_64-linux-gnu/")
            shutil.copy("/run/cms/mcrypt.so", root / "mcrypt.so")
            (root / "usr/local/etc/php/conf.d/mcrypt.ini").write_text("extension=/mcrypt.so")
        report["php"] = run(*php, "-r", "echo PHP_VERSION;").strip()
        report["cms"] = re.search(
            r"VERSION['\"],\s*['\"]([\d.]+)", (shop / "index.php").read_text()
        )[1]
        result = run(
            *php,
            "/shop/install/cli_install.php",
            "install",
            "--username",
            "admin",
            "--password",
            pw,
            "--email",
            "qa@example.com",
            "--http_server",
            base,
            "--db_hostname",
            "127.0.0.1",
            "--db_username",
            "shop",
            "--db_password",
            "LocalShopQA",
            "--db_database",
            "shop",
            "--db_driver",
            "mysqli",
            "--db_prefix",
            "oc_",
            "--db_port",
            "3306",
            "--language",
            "en-gb",
        )
        if not (shop / "config.php").stat().st_size:
            raise ValueError("CMS installer " + result[-350:])
        shutil.rmtree(shop / "install")
        if oc == "23":
            import logging

            logging.disable(logging.INFO)
            from pyftpdlib.authorizers import DummyAuthorizer
            from pyftpdlib.handlers import FTPHandler
            from pyftpdlib.servers import FTPServer

            a = DummyAuthorizer()
            a.add_user("lab", pw, str(shop), perm="elradfmwMT")
            FTPHandler.authorizer = a
            srv = FTPServer(("127.0.0.1", 2121), FTPHandler)
            threading.Thread(
                target=srv.serve_forever, daemon=True, kwargs={"handle_exit": False}
            ).start()
            for k, v in dict(
                status=1,
                hostname="127.0.0.1",
                port=2121,
                username="lab",
                password=pw,
                root="/",
            ).items():
                sql(
                    f"DELETE FROM oc_setting WHERE `key`='config_ftp_{k}'; "
                    f"INSERT INTO oc_setting SET store_id=0,code='config',`key`='config_ftp_{k}',value='{v}',serialized=0"
                )
        write_php_sandbox_ini(root)
        done("CMS installed")
        os.environ["PHP_CLI_SERVER_WORKERS"] = "4"
        server = sp.Popen(
            php + ["-S", "127.0.0.1:8080", "-t", "/shop"],
            stdout=open("/tmp/web", "w"),
            stderr=sp.STDOUT,
        )
        auth = {}
        deadline = time.monotonic() + 12
        while True:
            if server.poll() is not None:
                raise RuntimeError("PHP exited before login")
            try:
                login = request(url("common/login"))
                break
            except requests.ConnectionError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.1)
        if oc == "4":
            auth["login_token"] = re.search("login_token=([a-zA-Z0-9]+)", login.text)[1]
        r = request(
            url("common/login.login" if oc == "4" else "common/login"),
            data={"username": "admin", "password": pw},
            allow_redirects=False,
        )
        link = decode(r)["redirect"] if oc == "4" else r.headers["Location"]
        key = "token" if oc == "23" else "user_token"
        auth = {key: parse_qs(urlparse(link).query)[key][0]}
        assert "dashboard" in link
        done("login")
        return smoke()

    def install_strizh(name, upgrade):
        data = Path(name).read_bytes()
        if oc == "4" and not lite:
            with zipfile.ZipFile(io.BytesIO(data)) as z:
                data = z.read(
                    next(x for x in z.namelist() if x.endswith(pkg + ".ocmod.zip"))
                )
        if oc == "4" and upgrade:
            folder = shop / "extension" / pkg
            with zipfile.ZipFile(io.BytesIO(data)) as z:
                assert sum(x.file_size for x in z.infolist()) < MAX_ARCHIVE_UNCOMPRESSED
                for entry in z.infolist():
                    if entry.is_dir() or entry.filename.split("/")[0] not in (
                        "admin",
                        "catalog",
                        "system",
                        "image",
                        "ocmod",
                    ):
                        continue
                    dest = folder / entry.filename
                    assert dest.resolve().is_relative_to(folder.resolve())
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    dest.write_bytes(z.read(entry))
            done("OC4 overlay upgrade")
            return url("extension/" + pkg + "/module/" + mod)
        route = {
            "23": "extension/installer/upload",
            "3": "marketplace/installer/upload",
            "4": "marketplace/installer.upload",
        }[oc]
        row = decode(
            request(
                url(route), files={"file": (pkg + ".ocmod.zip", data, "application/zip")}
            )
        )
        if oc == "23":
            for step in row["step"]:
                decode(
                    request(step["url"].replace("&amp;", "&"), data={"path": step["path"]})
                )
        elif oc == "3":
            chain(row["next"])
        else:
            i = sql(
                f"SELECT extension_install_id FROM oc_extension_install WHERE code='{pkg}'"
            )
            assert i, "missing package"
            chain(url("marketplace/installer.install", extension_install_id=i))
        if oc != "4":
            request(
                url(
                    ("extension" if oc == "23" else "marketplace") + "/modification/refresh"
                )
            )
        done("installed " + name)
        if oc == "4":
            decode(request(url("extension/module.install", extension=pkg, code=mod)))
        elif not upgrade:
            request(url("extension/extension/module/install", extension=mod))
        settings = url("extension/" + (pkg + "/" if oc == "4" else "") + "module/" + mod)
        r = request(settings)
        assert (
            "strizh" in r.text.lower() or "Стриж" in r.text or "social_login" in r.text
        ) and "logout" in r.text, ("settings", len(r.text), r.text[:100])
        done("opened settings " + name)
        return settings

    def install_generic(name, upgrade):
        data = Path(name).read_bytes()
        meta = inspect_archive_safety(data, oc=oc)
        if meta["format"] == "unsupported":
            raise ValueError("Unsupported archive layout for OpenCart installer")
        pcode = meta["package_code"]
        done(f"archive safety verified ({meta['format']}, {meta['file_count']} files)")

        if oc == "4" and upgrade and (shop / "extension" / pcode).exists():
            folder = shop / "extension" / pcode
            with zipfile.ZipFile(io.BytesIO(data)) as z:
                for entry in z.infolist():
                    if entry.is_dir() or entry.filename.split("/")[0] not in (
                        "admin",
                        "catalog",
                        "system",
                        "image",
                        "ocmod",
                    ):
                        continue
                    dest = folder / entry.filename
                    assert dest.resolve().is_relative_to(folder.resolve())
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    dest.write_bytes(z.read(entry))
            done("generic OC4 overlay upgrade")
        else:
            upload_name = (
                f"{pcode}.ocmod.xml"
                if meta["format"] == "ocmod_xml"
                else f"{pcode}.ocmod.zip"
            )
            mime = "application/xml" if meta["format"] == "ocmod_xml" else "application/zip"
            route = {
                "23": "extension/installer/upload",
                "3": "marketplace/installer/upload",
                "4": "marketplace/installer.upload",
            }[oc]
            row = decode(
                request(url(route), files={"file": (upload_name, data, mime)})
            )
            if oc == "23":
                for step in row.get("step", []):
                    decode(
                        request(
                            step["url"].replace("&amp;", "&"),
                            data={"path": step["path"]},
                        )
                    )
            elif oc == "3":
                next_url = row["next"].replace("&amp;", "&")
                install_id = parse_qs(urlparse(next_url).query)["extension_install_id"][0]
                assert install_id.isdecimal() and int(install_id) > 0
                meta["install_id"] = int(install_id)
                chain(next_url)
            else:
                i = sql(
                    "SELECT extension_install_id FROM oc_extension_install ORDER BY extension_install_id DESC LIMIT 1"
                )
                assert i, "missing OC4 extension_install_id"
                meta["install_id"] = int(i)
                chain(url("marketplace/installer.install", extension_install_id=i))

        if oc != "4":
            request(
                url(
                    ("extension" if oc == "23" else "marketplace") + "/modification/refresh"
                )
            )
            ocmod_log = shop / "system/storage/logs/ocmod.log"
            if ocmod_log.exists():
                parsed = parse_ocmod_log(ocmod_log.read_text(errors="replace"))
                report["ocmod_not_found_count"] = parsed["not_found"]
                report["ocmod_error_count"] = parsed["errors"]
                assert parsed["errors"] == 0, f"OCMOD error in ocmod.log: {parsed}"
                done(f"ocmod refresh (not_found={parsed['not_found']})")

        settings_url = None
        activated = []
        for ext_type, ext_code in meta["extensions"][:4]:
            if oc == "4":
                decode(
                    request(
                        url(f"extension/{ext_type}.install", extension=pcode, code=ext_code)
                    )
                )
                s_url = url(f"extension/{pcode}/{ext_type}/{ext_code}")
            else:
                if not upgrade:
                    request(
                        url(f"extension/extension/{ext_type}/install", extension=ext_code)
                    )
                s_url = url(f"extension/{ext_type}/{ext_code}")
            r = request(s_url)
            low = r.text.lower()
            assert (
                "logout" in low
                and "fatal error" not in low
                and "parse error" not in low
                and "uncaught error" not in low
            ), f"Settings page failed for {ext_type}/{ext_code}"
            activated.append((ext_type, ext_code))
            if settings_url is None:
                settings_url = s_url
            done(f"activated and opened settings {ext_type}/{ext_code}")

        return settings_url, meta, activated

    def uninstall_generic(meta, activated):
        pcode = meta["package_code"]
        for ext_type, ext_code in activated:
            if oc == "4":
                decode(
                    request(
                        url(
                            f"extension/{ext_type}.uninstall",
                            extension=pcode,
                            code=ext_code,
                        )
                    )
                )
            else:
                request(
                    url(f"extension/extension/{ext_type}/uninstall", extension=ext_code)
                )
            done(f"uninstalled {ext_type}/{ext_code}")
        if oc == "4":
            chain(url("marketplace/installer.uninstall", extension_install_id=meta["install_id"]))
        else:
            if oc == "3":
                chain(url("marketplace/install/uninstall", extension_install_id=meta["install_id"]))
            request(
                url(
                    ("extension" if oc == "23" else "marketplace") + "/modification/refresh"
                )
            )
        smoke()
        done("post-uninstall smoke clean")

    def main():
        nonlocal phase
        baseline_sec = baseline()
        before_files = _snapshot_files(shop) if is_generic else set()
        before_tables = db_tables() if is_generic else set()

        phase = "install"
        extra_routes = []
        extra_shots = []
        meta = None
        activated = []

        if not is_generic:
            if job["scenario"] == "upgrade":
                install_strizh("old.zip", False)
                sql(
                    f"INSERT INTO oc_setting SET store_id=0,code='module_{mod}',`key`='module_{mod}_lab_marker',value='preserved',serialized=0"
                )
            settings = install_strizh("new.zip", job["scenario"] == "upgrade")
            if job["scenario"] == "upgrade":
                assert (
                    sql(
                        f"SELECT value FROM oc_setting WHERE `key`='module_{mod}_lab_marker'"
                    )
                    == "preserved"
                )
                done("upgrade marker")
        else:
            marker_key = f"miro_lab_upgrade_marker_{oc}"
            if job["scenario"] == "upgrade" and Path("old.zip").exists():
                install_generic("old.zip", False)
                sql(
                    f"INSERT INTO oc_setting SET store_id=0,code='miro_lab',`key`='{marker_key}',value='preserved',serialized=0"
                )
            settings, meta, activated = install_generic(
                "new.zip", job["scenario"] == "upgrade"
            )
            if job["scenario"] == "upgrade" and Path("old.zip").exists():
                assert (
                    sql(f"SELECT value FROM oc_setting WHERE `key`='{marker_key}'")
                    == "preserved"
                )
                done("generic upgrade marker preserved")
            if meta and meta.get("manifest"):
                extra_routes = meta["manifest"].get("smoke_routes", [])
                extra_shots = meta["manifest"].get("screenshots", [])

        phase = "smoke"
        if job.get("simulate_failure"):
            (shop / "index.php").rename(shop / "index.php.offline")
        after_sec = smoke(extra_routes)
        if baseline_sec > 0.05:
            ratio = round(after_sec / baseline_sec, 2)
            report["latency_ratio"] = ratio
            if is_generic and ratio > 3.0 and after_sec > 1.5:
                raise RuntimeError(f"Storefront latency regression: {ratio}x ({after_sec:.2f}s)")

        phase = "browser"
        if Path("screens.py").exists():
            if not is_generic:
                from screens import capture

                js_errors = capture(http, settings, base, out, lite, done) or []
            else:
                from screens import capture_generic

                js_errors = (
                    capture_generic(http, settings, base, out, extra_shots, done) or []
                )
            report["js_console_errors"] = js_errors

        if is_generic and job["scenario"] == "clean":
            phase = "uninstall"
            uninstall_generic(meta, activated)
            after_files = _snapshot_files(shop)
            after_tables = db_tables()
            diff = diff_uninstall_leftovers(
                before_files, after_files, before_tables, after_tables
            )
            report["leftover_files_count"] = diff["leftover_files_count"]
            report["leftover_tables"] = diff["leftover_tables"]

        phase = "logs"
        combined_logs = ""
        for lp in (root / "tmp/php.log", Path("/tmp/web")):
            if lp.exists():
                combined_logs += "\n" + lp.read_text(errors="replace")
        if re.search(r"PHP (Fatal|Parse) error", combined_logs):
            raise RuntimeError("PHP Fatal or Parse error detected in sandbox log")
        report["outbound_attempts"] = scan_outbound_attempts(combined_logs)

        report["passed"] = True
        report["evidence_tier"] = detect_evidence_tier(
            profile, True, report["network_isolation"]
        )

    try:
        main()
    except Exception as exc:
        report["phase"] = phase
        report["reason"] = type(exc).__name__
        print("failed:", phase, type(exc).__name__)
    (out / "report.json").write_text(json.dumps(report))


if __name__ == "__main__":
    _run_vm()
