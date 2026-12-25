"""Runs only inside the disposable offline guest. Never uses operator accounts."""

import io
import json
import os
import re
import secrets
import shutil
import subprocess as sp
import threading
import time
import zipfile
from pathlib import Path
from urllib.parse import urlparse, parse_qs, urlencode
import requests

job = json.loads(Path("job.json").read_text())
oc = job["oc"]
assert oc in ("23", "3", "4")
lite = job["slug"] == "strizh-lite"
mod = "strizh_lite" if lite else "social_login"
pkg = "strizh_lite" if lite else "wellsoft_social_login"
root = Path("/php" + oc)
shop = root / "shop"
base = "http://127.0.0.1:8080/"
admin = base + "admin/index.php"
pw = secrets.token_hex(7)
http = requests.Session()
http.trust_env = False
out = Path("/tmp/results")
report = {
    "passed": False,
    "checks": [],
    "network": "loopback",
    "oc": oc,
    "slug": job["slug"],
    "scenario": job["scenario"],
}
phase = "baseline"


def done(label):
    report["checks"].append(label)
    print("OK", label)


def run(*args, **kwargs):
    return sp.run(
        args, check=True, stdout=sp.PIPE, stderr=sp.STDOUT, timeout=40, **kwargs
    ).stdout.decode(errors="replace")


def sql(q):
    return run("mariadb", "-N", "shop", input=q.encode()).strip()


def request(url, **kw):
    assert url.startswith(base)
    r = http.request(
        "POST" if ("data" in kw or "files" in kw) else "GET", url, timeout=24, **kw
    )
    if r.status_code >= 400:
        raise RuntimeError(f"HTTP {r.status_code} {urlparse(url).path}")
    return r


def decode(r):
    try:
        row = r.json()
    except Exception:
        raise ValueError("Installer response " + r.text[:190]) from None
    if row == []:
        return {}
    if row.get("error"):
        raise ValueError(str(row["error"])[:200])
    return row


def url(route, **kw):
    return admin + "?" + urlencode(dict(route=route, **auth, **kw))


def baseline():
    global auth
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
    run("mount", "--bind", "/dev", str(root / "dev"))
    run("chmod", "1777", str(root / "tmp"))
    run("chown", "-R", "65534:65534", str(shop))
    php = ["chroot", "--userspec=65534:65534", str(root), "/usr/local/bin/php"]
    if oc == "23":
        shutil.copy("/run/cms/libmcrypt.so.4", root / "lib/x86_64-linux-gnu/")
        shutil.copy("/run/cms/mcrypt.so", root / "mcrypt.so")
        (root / "usr/local/etc/php/conf.d/mcrypt.ini").write_text(
            "extension=/mcrypt.so"
        )
    report["php"] = run(*php, "-r", "echo PHP_VERSION;")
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
                f"DELETE FROM oc_setting WHERE `key`='config_ftp_{k}'; INSERT INTO oc_setting SET store_id=0,code='config',`key`='config_ftp_{k}',value='{v}',serialized=0"
            )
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
    smoke()


def smoke():
    for route in [
        "common/home",
        "product/product&product_id=40",
        "checkout/cart",
        "checkout/checkout",
        "account/login",
    ]:
        r = request(base + "index.php?route=" + route)
        assert (
            len(r.content) > 900
            and "</html>" in r.text.lower()
            and "fatal error" not in r.text.lower()
        ), (route, len(r.content), r.text[:140])
    dash = request(url("common/dashboard"))
    assert "logout" in dash.text and "dashboard" in dash.text
    done("storefront, product, cart, checkout, account, admin")


def chain(link):
    for _ in range(24):
        row = decode(request(link.replace("&amp;", "&")))
        link = row.get("next")
        if not link:
            return
    raise ValueError("installer timeout")


def package_id(action):
    table = request(url("marketplace/installer")).text.replace("&amp;", "&")
    for row in re.findall("<tr[^>]*>.*?</tr>", table, re.S):
        if pkg in row or "Strizh Lite" in row or "Стриж" in row:
            m = re.search(
                "route=marketplace/installer[.]"
                + action
                + '[^"]*?extension_install_id=([0-9]+)',
                row,
            )
            if m:
                return m[1]


def install(name, upgrade):
    data = Path(name).read_bytes()
    if oc == "4" and not lite:
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            data = z.read(
                next(x for x in z.namelist() if x.endswith(pkg + ".ocmod.zip"))
            )
    if oc == "4" and upgrade:
        # OC4's uninstall removes settings. Follow the documented in-place update.
        folder = shop / "extension" / pkg
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            assert sum(x.file_size for x in z.infolist()) < 128 * 1024**2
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


def main():
    global phase
    baseline()
    phase = "install"
    if job["scenario"] == "upgrade":
        install("old.zip", False)
        sql(
            f"INSERT INTO oc_setting SET store_id=0,code='module_{mod}',`key`='module_{mod}_lab_marker',value='preserved',serialized=0"
        )
    settings = install("new.zip", job["scenario"] == "upgrade")
    if job["scenario"] == "upgrade":
        assert (
            sql(f"SELECT value FROM oc_setting WHERE `key`='module_{mod}_lab_marker'")
            == "preserved"
        )
        done("upgrade marker")
    phase = "smoke"
    if job.get("simulate_failure"):
        (shop / "index.php").rename(shop / "index.php.offline")
    smoke()
    phase = "browser"
    if Path("screens.py").exists():
        from screens import capture

        capture(http, settings, base, out, lite, done)
    phase = "logs"
    log = root / "tmp/php.log"
    if log.exists():
        assert not re.search("PHP (Fatal|Parse) error", log.read_text(errors="replace"))
    report["passed"] = True


try:
    main()
except Exception as exc:
    report["phase"] = phase
    report["reason"] = type(exc).__name__
    print("failed:", phase, type(exc).__name__)
(out / "report.json").write_text(json.dumps(report))
