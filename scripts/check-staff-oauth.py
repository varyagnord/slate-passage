"""Check the administrative OAuth flow with local providers and a disposable database."""
import json
import os
import re
import secrets
import socket
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

import requests

ROOT = Path(__file__).resolve().parents[1]
APP = ROOT / "target/debug/miropencart-app"


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def reply(self, value):
        data = json.dumps(value).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        assert self.path.startswith("/yandex/info")
        self.reply(dict(id="858", client_id="fixture", default_email="owner@example.org",
                        display_name="Test Owner"))

    def do_POST(self):
        form = parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode())
        if self.path.endswith("/token"):
            assert len(form["code_verifier"][0]) >= 43
            self.reply(dict(access_token="test", state=form.get("state", [None])[0], user_id=858))
        else:
            assert self.path == "/vk/info"
            self.reply(dict(user=dict(user_id=858, email="owner@example.org", first_name="Test")))


def run():
    db = "miro-social-" + secrets.token_hex(5)
    subprocess.run(["docker", "run", "--rm", "-d", "--name", db, "-p", "127.0.0.1::5432",
                    "-e", "POSTGRES_PASSWORD=fixture", "pgvector/pgvector:0.8.7-pg19-bookworm"],
                   check=True, stdout=subprocess.DEVNULL)
    proc = None
    with tempfile.TemporaryDirectory() as temp, ThreadingHTTPServer(("127.0.0.1", 0), Provider) as mock:
        try:
            threading.Thread(target=mock.serve_forever, daemon=True).start()
            pg = subprocess.check_output(["docker", "port", db, "5432/tcp"], text=True).strip()
            with socket.socket() as sock:
                sock.bind(("127.0.0.1", 0))
                port = sock.getsockname()[1]
            site = f"http://localhost:{port}"
            env = dict(PATH=os.environ["PATH"], APP_PORT=str(port), APP_HOST="127.0.0.1",
                       DATABASE_URL=f"postgres://postgres:fixture@{pg}/postgres",
                       PRIMARY_ORIGIN=site, DOCS_ORIGIN=f"http://docs.localhost:{port}",
                       STATIC_DIR=str(ROOT / "crates/templates/static"),
                       RELEASE_DIR=temp+"/releases", MEDIA_DIR=temp+"/media", MONITOR_DIR=temp+"/monitor",
                       AUTH_SETTINGS_KEY=secrets.token_urlsafe(32),
                       DEV_OAUTH_MOCK_ORIGIN=f"http://127.0.0.1:{mock.server_port}")
            for _ in range(100):
                if subprocess.run(["docker","exec",db,"pg_isready","-h","127.0.0.1"], capture_output=True).returncode == 0:
                    break
                time.sleep(.15)
            proc = subprocess.Popen([APP], env=env, cwd=temp, stdout=subprocess.DEVNULL)
            for _ in range(100):
                try:
                    if requests.get(site+"/readyz", timeout=1).ok:
                        break
                except requests.ConnectionError:
                    pass
                if proc.poll() is not None:
                    raise RuntimeError("fixture exited")
                time.sleep(.15)
            password = secrets.token_urlsafe(24)
            subprocess.run([APP, "set-admin-password", "alfa_it"], input=password, text=True,
                           cwd=temp, env=env, check=True, stdout=subprocess.DEVNULL)
            def post(client, path, **form):
                return client.post(site+path, data=form, headers={"Origin":site}, allow_redirects=False, timeout=5)

            def flow(client, provider, purpose):
                start = post(client, "/auth/"+provider, purpose=purpose)
                assert start.status_code == 303, (start.status_code, start.text[:400])
                params = parse_qs(urlsplit(start.headers["Location"]).query)
                state = params["state"][0]
                return client.get(site+f"/auth/{provider}/callback", params=dict(
                    state=state, code="test", device_id="test-device"), allow_redirects=False, timeout=5)

            owner = requests.Session()
            assert post(owner,"/admin/login",login="alfa_it",password=password).headers["Location"] == "/admin"
            assert post(owner,"/auth/sber",purpose="admin_link").status_code == 404
            subprocess.run(["docker","exec",db,"psql","-U","postgres","-c",
                            "UPDATE users SET email='owner@example.org' WHERE username='alfa_it'"],
                           check=True,stdout=subprocess.DEVNULL)
            for provider, client_id in (("yandex","fixture"), ("vk","12345")):
                assert post(owner,"/admin/auth/"+provider,client_id=client_id,secret="fixture",
                            request_email="on",enabled="on").status_code == 303
                fresh = requests.Session()
                assert "Войдите с паролем" in flow(fresh,provider,"admin_login").text
                assert fresh.get(site+"/admin",allow_redirects=False).status_code == 303
                prompt = flow(owner,provider,"admin_link")
                token = re.search(r'name="token" value="([^"]+)"', prompt.text)[1]
                assert post(owner,"/admin/security/social/confirm",token=token).status_code == 303
                resume = flow(fresh,provider,"admin_login")
                assert 'http-equiv="refresh" content="0;url=/admin"' in resume.text
                assert 'no-store' in resume.headers["Cache-Control"]
                assert "Продолжить" not in resume.text
                for route in ("/admin", "/seller/modules"):
                    assert fresh.get(site+route,allow_redirects=False).status_code == 200
                assert post(fresh,"/auth/"+provider,purpose="admin_link").status_code == 428
                assert post(fresh,"/admin/security/social/"+provider+"/unlink").status_code == 428
                def policy(value):
                    subprocess.run(["docker","exec",db,"psql","-U","postgres","-v","ON_ERROR_STOP=1","-c",
                                    f"UPDATE users SET admin_password_only={value} WHERE username='alfa_it'"],
                                   check=True,stdout=subprocess.DEVNULL)
                policy("false")
                gated = requests.Session()
                step = flow(gated,provider,"admin_login")
                assert 'http-equiv="refresh" content="0;url=/admin/passkey"' in step.text
                assert gated.get(site+"/admin",allow_redirects=False).status_code == 303
                policy("true")
                assert post(owner,"/admin/security/social/"+provider+"/unlink").status_code == 303
                assert fresh.get(site+"/admin",allow_redirects=False).status_code == 303
                print("PASS", provider, "explicit link, returning admin + author, step-up, unlink", flush=True)
        finally:
            if proc:
                proc.terminate()
                proc.wait(timeout=10)
            subprocess.run(["docker","rm","-f",db],stdout=subprocess.DEVNULL,check=True)


if __name__ == "__main__":
    run()
