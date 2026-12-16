"""Run against local Docker images only. Creates and removes its own isolated database."""
import base64
import hashlib
import secrets
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor

origin = "https://miropencart.ru"
path = "http://127.0.0.1:8080/admin/autopublish/plan"
cookie = secrets.token_bytes(32)
digest = hashlib.sha256(cookie).hexdigest()
token = base64.urlsafe_b64encode(cookie).rstrip(b"=").decode()
containers = []


def docker(*args):
    return subprocess.check_output(["docker", *args], timeout=45)


def start(*args):
    cid = docker("run", "--pull=never", "-d", *args).strip().decode()
    containers.append(cid)
    return cid


def ready(cid, *args):
    for _ in range(60):
        try:
            docker("exec", cid, *args)
            return
        except subprocess.CalledProcessError:
            time.sleep(1)
    raise RuntimeError("Container did not become ready")


def sql(statement):
    return docker("exec", db, "psql", "-U", "postgres", "-XAt", "-v",
                  "ON_ERROR_STOP=1", "-c", statement).strip()


def request(form=None, source=origin, auth=True):
    args = ["exec", site, "curl", "-siS", "--max-time", "10",
            "-H", "Host: miropencart.ru", "-H", "Origin: " + source]
    if auth:
        args.extend(["-b", "__Host-miropencart-admin=" + token])
    if form:
        args.extend(["-d", form])
    return docker(*args, path)


if not __debug__ or len(sys.argv) != 2:
    sys.exit("Run python3 scripts/distribution-test.py LOCAL_APP_IMAGE")
try:
    db = start("--network=none", "-e", "POSTGRES_HOST_AUTH_METHOD=trust",
               "pgvector/pgvector:0.8.7-pg19-bookworm")
    ready(db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres")
    site = start("--network=container:" + db, "-e", "RELEASE_DIR=/app/releases",
                 "-e", "MEDIA_DIR=/tmp/public", "-e", "PRIMARY_ORIGIN=" + origin,
                 "-e", "DATABASE_URL=postgres://postgres@127.0.0.1/postgres", sys.argv[1])
    ready(site, "curl", "-fs", "http://localhost:8080/readyz")
    assert b" 303 " in request(auth=False).splitlines()[0]
    sql(f"""INSERT INTO admin_sessions(token_hash,user_id,expires_at,passkey_at,password_at)
         VALUES(decode('{digest}','hex'),'019af100-0000-7000-8000-000000000001',
         now()+interval '2 minutes',now(),now())""")
    page = request()
    assert b"no-store" in page and page.count(b'id="item-') == 33
    form = "key=vk&group=start&phase=working&revision=0"
    assert b" 403 " in request(form, "https://example.invalid").splitlines()[0]
    for bad in ("key=unknown", "group=check", "phase=live", "revision=-1"):
        key = bad.split("=")[0]
        data = "&".join(bad if s.startswith(key + "=") else s for s in form.split("&"))
        assert b" 400 " in request(data).splitlines()[0]
    with ThreadPoolExecutor(2) as pool:
        results = list(pool.map(request, [form, form.replace("working", "blocked")]))
    assert all(b" 303 " in r.splitlines()[0] for r in results)
    assert sum(b"result=conflict" in r for r in results) == 1
    assert sum(b"result=saved" in r for r in results) == 1
    assert sql("SELECT count(*) FROM distribution_progress") == b"1"
    assert b"result=saved" in request(form.replace("revision=0", "revision=1"))
    assert sql("SELECT max(revision) FROM distribution_progress WHERE item='vk'") == b"2"
    assert sql("SELECT count(*) FROM mspos_jobs") == b"0"
    print("Distribution plan OK")
finally:
    for container in reversed(containers):
        subprocess.run(["docker", "rm", "-fv", container], check=True, stdout=subprocess.DEVNULL)
