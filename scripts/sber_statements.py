#!/usr/bin/env python3
"""Single-purpose OAuth grant for statement import. Never sign payments."""
import argparse
import base64
import fcntl
import getpass
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import ssl
import stat
import subprocess
import sys
import tempfile
import time
from urllib.parse import parse_qs, urlencode, urlsplit

PRIVATE = Path('/var/lib/miro-sber-statements')
SERVICES = Path('/etc/miropencart/services')
SCOPE = 'openid GET_STATEMENT_ACCOUNT'
AUTH = 'https://sbi.sberbank.ru:9443/ic/sso/api/v2/oauth/authorize'
REDIRECT = 'https://miropencart.ru/bank/sber/statement-callback'
GROUP = 10001
MARGIN = 900


def check(ok):
    if not ok:
        raise ValueError('check failed')


def private_file(path, shared=False):
    st = path.lstat()
    check(stat.S_ISREG(st.st_mode) and st.st_uid == os.geteuid() and st.st_nlink == 1)
    check(not st.st_mode & (0o027 if shared else 0o077))
    if shared and st.st_mode & 0o040:
        check(st.st_gid == GROUP)


def save(path, data, shared=False):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as out:
        tmp = Path(out.name)
        try:
            out.write(data)
            out.flush()
            if shared:
                os.fchown(out.fileno(), -1, GROUP)
                os.fchmod(out.fileno(), 0o440)
            os.fsync(out.fileno())
            os.replace(tmp, path)
            fd = os.open(path.parent, os.O_DIRECTORY | os.O_RDONLY)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        finally:
            tmp.unlink(missing_ok=True)


def read(path):
    private_file(path)
    return json.loads(path.read_bytes())


def start(client, now):
    verifier = secrets.token_urlsafe(48)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip('=')
    session = dict(state=secrets.token_hex(32), nonce=secrets.token_hex(32),
                   client=client, verifier=verifier, started=now)
    link = AUTH + '?' + urlencode(dict(client_id=client, response_type='code',
        redirect_uri=REDIRECT, scope=SCOPE, state=session['state'], nonce=session['nonce'],
        code_challenge=challenge, code_challenge_method='S256'))
    return session, link


def redeem(session, url, client, now):
    check(0 <= now-session['started'] < 600 and session['client'] == client)
    check(len(url) < 8192 and url.startswith(REDIRECT+'?') and '#' not in url)
    params = parse_qs(urlsplit(url).query, strict_parsing=True, keep_blank_values=True, max_num_fields=8)
    check('error' not in params and len(params['state']) == len(params['code']) == 1)
    check(secrets.compare_digest(params['state'][0], session['state']))
    code = params['code'][0]
    check(re.fullmatch(r'[!-~]{1,2048}', code))
    return dict(grant_type='authorization_code', code=code, code_verifier=session['verifier'],
                redirect_uri=REDIRECT)


def request(fields, *, rotate=False):
    ctx = ssl.create_default_context(cafile=str(SERVICES/'sber-ca.pem'))
    ctx.minimum_version = ssl.TLSVersion.TLSv1_2
    ctx.load_cert_chain(str(SERVICES/'sber-business.pem'))
    conn = http.client.HTTPSConnection('fintech.sberbank.ru', 9443, context=ctx, timeout=15)
    try:
        # No proxy, redirects, request logging or automatic retries.
        if rotate:
            conn.request('POST', '/ic/sso/api/v1/change-client-secret?' + urlencode(fields),
                         b'', {'Accept':'application/json','Content-Type':'application/json'})
        else:
            conn.request('POST', '/ic/sso/api/v2/oauth/token', urlencode(fields), {
                'Accept': 'application/json', 'Content-Type': 'application/x-www-form-urlencoded'})
        res = conn.getresponse()
        check(res.status == 200 and res.headers.get_content_type() == 'application/json')
        data = res.read(65537)
        check(len(data) <= 65536)
        return json.loads(data)
    finally:
        conn.close()


def validate(reply, nonce=None):
    check(reply['token_type'].lower() == 'bearer')
    check(sorted(reply['scope'].split()) == sorted(SCOPE.split()))
    check(type(reply['expires_in']) is int and MARGIN < reply['expires_in'] <= 86400)
    for name in ('access_token', 'refresh_token'):
        check(re.fullmatch(r'[!-~]{16,8192}', reply[name]))
    check(reply['refresh_token'] != reply['access_token'])
    if nonce:
        # Only correlate the response over the authenticated direct TLS channel.
        # Never use ID claims as authentication, identity or authorization.
        _, body, _ = reply['id_token'].split('.')
        claims = json.loads(base64.b64decode(body+'='*(-len(body)%4), altchars=b'-_', validate=True))
        check(secrets.compare_digest(claims['nonce'], nonce))


DAY = 86400


def rotate_due(client, now):
    current = PRIVATE/'client.secret'
    pending = PRIVATE/'rotation.json'
    private_file(current)
    if pending.exists():
        saved = read(pending)
        check(saved['client'] == client)
        if secrets.compare_digest(current.read_text().strip(), saved['candidate']):
            pending.unlink()
            return
        raise ValueError('rotation needs reconciliation')
    if now - current.stat().st_mtime < 25*DAY:
        return
    grant = read(PRIVATE/'grant.json')
    check(grant['client'] == client and grant['scope'] == SCOPE and grant['expires'] > now+MARGIN)
    check(re.fullmatch('[a-zA-Z0-9]{38}', grant['access_token']))
    candidate = secrets.token_hex(32)
    save(pending, json.dumps(dict(client=client, candidate=candidate, started=now)).encode())
    result = request(dict(access_token=grant['access_token'], client_secret=current.read_text().strip(),
                          new_client_secret=candidate), rotate=True)
    days = result['clientSecretExpiration']
    check(type(days) is int and days > 0)
    save(current, candidate.encode())
    pending.unlink()
    check(days >= 30)


def publish_health(now, cert_ok):
    grant = read(PRIVATE/'grant.json')
    report = dict(checked=now, token_until=grant['expires'], certificate_ok=cert_ok,
                  secret_since=int((PRIVATE/'client.secret').stat().st_mtime),
                  pending=(PRIVATE/'rotation.json').exists())
    save(SERVICES/'sber-health.json', json.dumps(report).encode(), True)


def run(command, client, now, callback=None):
    session_file = PRIVATE/'pending.json'
    store = PRIVATE/'grant.json'
    access = SERVICES/'sber-read.token'
    if command == 'begin':
        session, link = start(client, now)
        save(session_file, json.dumps(session).encode())
        print(link)
        return
    nonce = None
    if command == 'finish':
        session = read(session_file)
        fields = redeem(session, callback, client, now)
        session_file.unlink()
        nonce = session['nonce']
    else:
        old = read(store)
        check(old['client'] == client and old['scope'] == SCOPE)
        check(re.fullmatch(r'[!-~]{16,8192}', old['access_token']))
        check(re.fullmatch(r'[!-~]{16,8192}', old['refresh_token']))
        if old['expires'] > now+MARGIN:
            # Recover publication after a crash between the two atomic replaces.
            if access.exists():
                private_file(access, True)
            if not access.exists() or access.read_bytes() != old['access_token'].encode():
                save(access, old['access_token'].encode(), True)
            return
        fields = dict(grant_type='refresh_token', refresh_token=old['refresh_token'])
    secret_file = PRIVATE/'client.secret'
    private_file(secret_file)
    secret = secret_file.read_text().strip()
    check(re.fullmatch(r'[!-~]{8,256}', secret))
    pending = PRIVATE/'rotation.json'
    if pending.exists():
        saved = read(pending)
        check(saved['client'] == client and re.fullmatch('[0-9a-f]{64}', saved['candidate']))
        secret = saved['candidate']
    reply = request(dict(fields, client_id=client, client_secret=secret))
    validate(reply, nonce)
    grant = dict(client=client, expires=now+reply['expires_in'], scope=SCOPE,
                 refresh_token=reply['refresh_token'], access_token=reply['access_token'])
    save(store, json.dumps(grant).encode())
    if pending.exists():
        # A successful OAuth response proves the bank accepted this candidate.
        save(secret_file, secret.encode())
        pending.unlink()
    save(access, grant['access_token'].encode(), True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('command', choices=['begin', 'finish', 'refresh'])
    args = parser.parse_args()
    os.umask(0o077)
    check(os.geteuid() == 0)
    for path, mask in ((PRIVATE, 0o077), (SERVICES, 0o027)):
        st = path.lstat()
        check(stat.S_ISDIR(st.st_mode) and st.st_uid == 0 and not st.st_mode & mask)
    for name in ('sber-business.pem', 'sber-ca.pem'):
        private_file(SERVICES/name, True)
    private_file(PRIVATE/'client.secret')
    # Advisory only. A warning must never block refreshing a still-valid grant.
    if time.time() - (PRIVATE/'client.secret').stat().st_mtime >= 30*86400:
        print('Rotate Sber Company client_secret before bank expiration', file=sys.stderr)
    cert = subprocess.run(['/usr/bin/openssl', 'x509', '-in', str(SERVICES/'sber-business.pem'),
                           '-noout', '-checkend', str(30*86400)], timeout=5,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if cert.returncode:
        print('Check Sber TLS identity and renew before expiration', file=sys.stderr)
    private_file(PRIVATE/'client.id')
    client = (PRIVATE/'client.id').read_text().strip()
    check(re.fullmatch('[a-zA-Z0-9._-]{1,256}', client))
    url = None
    if args.command == 'begin':
        check(sys.stdout.isatty())
    if args.command == 'finish':
        check(sys.stdin.isatty())
        url = getpass.getpass('Адрес возврата Сбера (ввод скрыт) ')
    with (PRIVATE/'lock').open('a') as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        now = int(time.time())
        if args.command == 'refresh':
            try:
                run('refresh', client, now)
                rotate_due(client, now)
            finally:
                publish_health(now, cert.returncode == 0)
        else:
            run(args.command, client, now, url)


if __name__ == '__main__':
    try:
        main()
    except Exception as err:
        # Never print an HTTP body, token, callback, file contents or stack.
        sys.exit('Sber statement authorization failed ('+type(err).__name__+')')


def notify_b2b_match(inn: str, amount_kopecks: int, purpose: str, reference: str) -> bool:
    """Optional webhook call to Rust `/api/internal/b2b-match` (requires B2B_MATCH_URL & B2B_STATEMENT_TOKEN)."""
    import json as _json
    import os as _os
    import urllib.request as _req

    url = _os.environ.get("B2B_MATCH_URL", "").strip()
    token = _os.environ.get("B2B_STATEMENT_TOKEN", "").strip()
    if not url.startswith("https://") or len(token) < 16 or amount_kopecks <= 0:
        return False
    body = _json.dumps({
        "inn": inn,
        "amount_kopecks": amount_kopecks,
        "purpose": purpose,
        "bank_source": "sber",
        "bank_reference": reference,
    }).encode("utf-8")
    r = _req.Request(
        url,
        data=body,
        headers={"Content-Type": "application/json", "Authorization": f"Bearer {token}"},
        method="POST",
    )
    try:
        with _req.urlopen(r, timeout=5) as resp:
            return resp.status == 200 and _json.loads(resp.read(4096)).get("matched") is True
    except Exception:
        return False
