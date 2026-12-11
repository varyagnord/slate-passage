"""End-to-end HTTP monitor regression on a disposable Docker network.
Build miropencart:http-monitor before running. Requires requests and BeautifulSoup.
Only the disposable PostgreSQL instance and Mailpit receive test data.
"""

import base64
import hashlib
import json
import os
import secrets
import shutil
import subprocess
import tempfile
import time
from pathlib import Path

import requests
from bs4 import BeautifulSoup

p = "monitor-qa-" + secrets.token_hex(3)
names = []
tmp = Path(tempfile.mkdtemp())
vol = p + "-buffer"


def run(*a, stdin=None):
    return subprocess.check_output(
        list(a), input=stdin, text=True, stderr=subprocess.PIPE
    ).strip()


def docker(*a):
    return run("docker", *a)


def launch(s, args, image, *cmd):
    name = p + "-" + s
    names.append(name)
    docker(
        "run",
        "-d",
        "--name",
        name,
        "--network",
        p,
        "--network-alias",
        s,
        *args,
        image,
        *cmd,
    )
    return name


def port(name, n):
    return "http://" + docker("port", name, str(n))


def eventually(fn, limit=55):
    stop = time.monotonic() + limit
    while time.monotonic() < stop:
        try:
            obj = fn()
            if obj:
                return obj
        except (
            requests.RequestException,
            AssertionError,
            subprocess.CalledProcessError,
        ):
            pass
        time.sleep(0.6)
    raise RuntimeError("timeout: " + str(fn.__code__.co_firstlineno))


def passed(s):
    print("PASS", s, flush=True)


def sql(q):
    return run(
        "docker",
        "exec",
        "-i",
        db,
        "psql",
        "-XAtq",
        "-v",
        "ON_ERROR_STOP=1",
        "-U",
        "postgres",
        "-d",
        "market",
        stdin=q,
    )


def env(**kwargs):
    return [a for k, v in kwargs.items() for a in ("-e", k + "=" + v)]


try:
    docker("network", "create", "--subnet", os.getenv("MONITOR_QA_SUBNET", "192.0.2.192/28"), p)
    db = launch(
        "db",
        env(POSTGRES_PASSWORD="test", POSTGRES_DB="market"),
        "pgvector/pgvector:0.8.7-pg19-bookworm",
    )
    eventually(lambda: "1" == sql("select 1"))
    mail = launch("mailpit", ["-p", "127.0.0.1::8025"], "axllent/mailpit:latest")
    mp = port(mail, 8025)
    args = env(
        RELEASE_DIR="/app/releases",
        PRIMARY_ORIGIN="http://localhost",
        DOCS_ORIGIN="http://docs.localhost",
        DATABASE_URL="postgres://postgres:test@db/market",
        MONITOR_DIR="/app/monitor",
        SMTP_HOST="mailpit",
        SMTP_PORT="1025",
        SMTP_TLS="local",
        MONITOR_TRUST_PROXY_ID="1",
        MONITOR_PROBE_URL="http://edge:8081/readyz",
    )
    app = launch(
        "app",
        ["-v", vol + ":/app/monitor", "-p", "127.0.0.1::8080", *args],
        "miropencart:http-monitor",
    )
    base = port(app, 8080)
    eventually(lambda: requests.get(base + "/readyz", timeout=2).ok)
    (tmp / "Caddyfile").write_text(
        ":8081 {\n import miropencart-recovery.caddy\n reverse_proxy app:8080 {\n header_up X-Miro-Request-Id {http.request.uuid}\n }\n}\n"
    )
    (tmp / "edge").mkdir()
    os.chmod(tmp / "edge", 0o755)
    edge = launch(
        "edge",
        [
            "-p",
            "127.0.0.1::8081",
            "-v",
            str(tmp / "edge") + ":/var/log/miro-monitor",
            "-v",
            str(tmp / "Caddyfile") + ":/etc/caddy/Caddyfile:ro",
            "-v",
            str(
                Path(__file__).resolve().parents[1]
                / "ops/spb/miropencart-recovery.caddy"
            )
            + ":/etc/caddy/miropencart-recovery.caddy:ro",
        ],
        "caddy:2-alpine",
    )
    front = port(edge, 8081)
    worker = launch(
        "worker",
        [
            *args,
            "-v",
            vol + ":/app/monitor",
            "-v",
            str(tmp / "edge") + ":/var/log/miro-monitor:ro",
            "-e",
            "MONITOR_EDGE_DIR=/var/log/miro-monitor",
        ],
        "miropencart:http-monitor",
        "http-monitor",
    )
    eventually(lambda: sql("select heartbeat>0 from monitor_runtime") == "t")
    passed("fresh database, independent worker")
    uid = sql(
        "insert into users(username,ref_code,email,display_name,role_code) values('monitorqa','monitorqa','qa@example.invalid','QA','superadmin') returning id"
    )
    raw = os.urandom(32)
    sql(
        f"insert into admin_sessions(token_hash,user_id,expires_at,passkey_at) values(decode('{hashlib.sha256(raw).hexdigest()}','hex'),'{uid}',now()+interval '20 minutes',now())"
    )
    s = requests.Session()
    s.headers["Origin"] = "http://localhost"
    s.cookies.set(
        "miropencart-admin", base64.urlsafe_b64encode(raw).decode().rstrip("=")
    )

    def post(path, data=None):
        return s.post(base + path, data=data, allow_redirects=False)

    assert (
        requests.get(base + "/admin/health", allow_redirects=False).status_code == 303
    )
    eventually(lambda: "Монитор работает" in s.get(base + "/admin/health").text)

    def save(enabled):
        return post(
            "/admin/health/settings",
            {
                "addresses": "alpha@example.invalid\nbeta@example.invalid",
                **({"enabled": "on"} if enabled else {}),
            },
        )

    assert (
        save(True).status_code == 303
        and post("/admin/health/settings/test").status_code == 303
    )

    def emails(text):
        return [
            m
            for m in requests.get(mp + "/api/v1/messages").json()["messages"]
            if text in m["Subject"]
        ]

    eventually(lambda: len(emails("Проверка оповещений")) == 2)
    assert all(len(m["To"]) == 1 for m in emails("Проверка оповещений"))
    passed("two independent SMTP deliveries")
    for i in range(50):
        assert (
            requests.get(
                front + "/untrusted-qa?token=qa-sensitive",
                headers={
                    "Referer": "http://localhost/catalog?token=qa-sensitive",
                    "Cookie": "secret=qa-sensitive",
                },
            ).status_code
            == 404
        )
    assert (
        requests.get(front + "/auth/email-confirm?token=qa-sensitive").status_code
        == 410
    )
    eventually(
        lambda: (
            sql(
                "select sum(total) from monitor_minutes where operation='Другие страницы' and status=404"
            )
            == "50"
        )
    )
    assert int(sql("select count(*) from monitor_events where status=404")) <= 6
    assert "qa-sensitive" not in sql(
        "select string_agg(row_to_json(e)::text,'') from monitor_events e"
    )
    r = s.get(base + "/admin/health?mode=all")
    assert "50 из 50" in r.text and "Ссылка для входа устарела" in r.text
    link = next(
        a["href"]
        for a in BeautifulSoup(r.text, "html.parser").select("a")
        if "404 · Другие страницы" in a.text
    )
    assert "market/catalog" in s.get(base + link).text
    passed("counts, safe examples, detail link, privacy")
    sql(
        f"insert into user_permission_overrides values('{uid}','monitor.configure',false)"
    )
    assert (
        s.get(base + "/admin/health/settings").status_code == 403
        and s.get(base + "/admin/health").ok
    )
    sql(f"delete from user_permission_overrides where user_id='{uid}'")
    docker("stop", "-t", "1", mail)
    assert post("/admin/health/settings/test").status_code == 303
    eventually(lambda: "Ошибка SMTP" in s.get(base + "/admin/health/settings").text)
    assert save(False).status_code == 303
    docker("start", mail)
    mp = port(mail, 8025)
    eventually(
        lambda: (
            json.loads(docker("exec", worker, "cat", "/app/monitor/ledger.json"))[
                "pending"
            ]
            == []
        )
    )
    assert save(True).status_code == 303
    passed("role separation, SMTP retry queued and cancel on disable")
    # Exercise thresholds across independent causes and quiet-time recovery.
    now_sql = "extract(epoch from now())::bigint"

    def faults(count, op, status, reason):
        sql(
            f"insert into monitor_events select uuidv7(),{now_sql},'docs','{op}','api',{status},'{reason}',1,'','','qa' from generate_series(1,{count})"
        )

    faults(2, "Оформление оплаты", 503, "payments_unconfigured")
    faults(1, "Оформление оплаты", 500, "database")
    faults(5, "Каталог", 500, "template")
    eventually(
        lambda: sql("select jsonb_array_length(incidents) from monitor_runtime") == "2",
        45,
    )
    sql("delete from monitor_events where release='qa'")
    # Seed an old ledger to exercise the quiet-time boundary without a ten-minute sleep.
    docker("stop", "-t", "1", worker)
    ledger = json.loads(
        docker(
            "run",
            "--rm",
            "--entrypoint",
            "cat",
            "-v",
            vol + ":/app/monitor",
            "miropencart:http-monitor",
            "/app/monitor/ledger.json",
        )
    )
    for incident in ledger["incidents"]:
        incident["last_bad"] = int(time.time()) - 603
    run(
        "docker",
        "run",
        "--rm",
        "-i",
        "--entrypoint",
        "sh",
        "-v",
        vol + ":/app/monitor",
        "miropencart:http-monitor",
        "-c",
        "cat > /app/monitor/ledger.json",
        stdin=json.dumps(ledger),
    )
    for op in ["Оформление оплаты", "Каталог"]:
        sql(
            f"insert into monitor_minutes values(({now_sql})/60*60,'docs','{op}','api',200,'ok',1,{now_sql},{now_sql})"
        )
    docker("start", worker)
    eventually(
        lambda: sql("select jsonb_array_length(incidents) from monitor_runtime") == "0",
        45,
    )
    passed(
        "critical failure grouping across causes, ordinary threshold, recovery requires successful operation"
    )
    # Confirm a real outage is recorded while both the market and PostgreSQL are offline.
    docker("stop", "-t", "1", db)
    r = requests.get(
        front + "/module/missing?token=qa-sensitive",
        headers={"Accept": "text/html"},
        timeout=65,
    )
    assert r.status_code == 500
    app_id = r.headers["X-Request-Id"]
    assert app_id.replace("-", "")[:12] in r.text
    docker("stop", "-t", "6", app)
    r = requests.get(
        front + "/catalog?token=qa-sensitive",
        headers={"Accept": "text/html", "Cookie": "x=qa-sensitive"},
    )
    assert r.status_code == 502
    eid = BeautifulSoup(r.text, "html.parser").code.text
    eventually(lambda: len(emails("Сбой · Проверка доступности")) == 2, 95)
    passed("outage alert with application and database stopped")
    docker("start", db)
    eventually(lambda: sql("select 1") == "1")
    docker("start", app)
    base = port(app, 8080)
    eventually(lambda: requests.get(base + "/readyz", timeout=2).ok)
    eventually(
        lambda: (
            sql(f"select count(*) from monitor_events where id in ('{app_id}','{eid}')")
            == "2"
        ),
        45,
    )
    assert "Caddy" in s.get(base + "/admin/health", params={"code": eid}).text
    assert (
        "Истекло время"
        in s.get(
            base + "/admin/health", params={"code": app_id.replace("-", "")[:12]}
        ).text
        or "Ошибка операции PostgreSQL"
        in s.get(base + "/admin/health", params={"code": app_id}).text
    )
    eventually(
        lambda: len(emails("Работа восстановлена · Проверка доступности")) == 2, 90
    )
    assert "qa-sensitive" not in (tmp / "edge" / "miro-edge.log").read_text()
    passed("edge request code, database replay, no duplicate, recovery mail")
finally:
    import sys

    if sys.exc_info()[0]:
        for n in names:
            print(
                n,
                subprocess.run(
                    ["docker", "logs", "--tail", "6", n], capture_output=True, text=True
                ).stderr[-800:],
            )
    for n in names[::-1]:
        subprocess.run(
            ["docker", "rm", "-fv", n],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    subprocess.run(
        ["docker", "volume", "rm", vol],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    subprocess.run(
        ["docker", "network", "rm", p],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    shutil.rmtree(tmp, ignore_errors=True)
