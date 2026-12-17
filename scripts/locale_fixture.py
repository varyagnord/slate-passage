"""MIRO_LOCALE_TEST=1 python3 -B scripts/basket-postgres.py. Isolated PostgreSQL and loopback model."""
import base64
import http.server
import json
import secrets
import threading
import time

import requests
from cryptography.hazmat.primitives.ciphers.aead import AESGCM


class Local(http.server.BaseHTTPRequestHandler):
    parts = []
    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers['content-length'])))
        assert self.headers['X-Miro-Lane'] == 'batch'
        system, user = [m['content'] for m in data['messages']]
        if 'JSON array' in system:
            parts = json.loads(user)
            self.parts.extend(parts)
            answer = json.dumps(['Translated '+v for v in parts])
        else:
            answer = 'Private translation'
        payload = json.dumps({'choices':[{'finish_reason':'stop','message':{'content':answer}}]}).encode()
        self.send_response(200)
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *args):
        pass


def configure(env, sql):
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Local)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    key, nonce = secrets.token_bytes(32), secrets.token_bytes(12)
    secret = nonce + AESGCM(key).encrypt(nonce, b'fixture', b'miropencart/easytokens/api-key/v1')
    env.update(DM_AI_ENABLED='1', DM_AI_KEY='test', DM_AI_MODEL='fixture',
               DM_AI_ENDPOINT=f'http://127.0.0.1:{server.server_port}/chat/completions',
               AI_SETTINGS_KEY=base64.urlsafe_b64encode(key).decode().rstrip('='))
    sql(f"""INSERT INTO ai_settings(settings,secret_ciphertext)
        VALUES ('{{"writing":true,"translation":true,"model":"easypro","daily_requests":0,"daily_tokens":10000000}}',
        decode('{secret.hex()}','hex')) ON CONFLICT(singleton) DO UPDATE SET
        settings=excluded.settings,secret_ciphertext=excluded.secret_ciphertext""")
    return server


def verify(sql, site, buyer):
    def wait(query, expected, seconds=15):
        until = time.monotonic()+seconds
        while time.monotonic()<until:
            if sql(query)==expected:
                return
            time.sleep(.15)
        raise AssertionError((query,sql(query),sql("SELECT job_type,status,count(*) FROM background_jobs GROUP BY 1,2")))
    seller=sql(f"SELECT id FROM users WHERE id<>'{buyer}' AND NOT is_anonymized LIMIT 1")
    sql(f"""UPDATE users SET preferred_lang='en' WHERE id='{seller}';
        UPDATE modules SET status='published',is_demo=false,seller_id='{seller}' WHERE slug='indexnow'""")
    wait("SELECT count(*) FROM locale_outbox","0")
    with requests.get(site+'/api/v1/locales/watch',params={'path':'/module/indexnow','lang':'en'},stream=True,timeout=22) as watch:
        assert watch.status_code==200, watch.status_code
        sql(f"""BEGIN;
            INSERT INTO module_reviews(module_id,author_id,rating,body,is_verified_buyer)
            SELECT id,'{buyer}',5,'Rollback test',true FROM modules WHERE slug='indexnow';
            ROLLBACK;""")
        assert sql("SELECT count(*) FROM locale_outbox")=="0"
        sql(f"""INSERT INTO module_reviews(module_id,author_id,rating,body,is_verified_buyer)
            SELECT id,'{buyer}',5,'UniqueFixture',true FROM modules WHERE slug='indexnow'""")
        assert b'data: ready' in watch.content,watch.content[:150]
    q="SELECT title FROM community_ready WHERE lang='en' AND path LIKE '/module/indexnow#review-%'"
    wait(q,"Translated UniqueFixture")
    sql("UPDATE module_reviews SET seller_reply='UniqueFixture' WHERE body='UniqueFixture'")
    wait(q.replace('#review-','#reply-'),"Translated UniqueFixture")
    assert Local.parts.count('UniqueFixture')<=11
    sql(f"""WITH c AS (INSERT INTO conversations(module_id,buyer_id,seller_id)
        SELECT id,'{buyer}','{seller}' FROM modules WHERE slug='indexnow' RETURNING id)
        INSERT INTO direct_messages(conversation_id,sender_id,body) SELECT id,'{buyer}','SecretMarker' FROM c""")
    wait("SELECT translated_body FROM direct_message_translations LIMIT 1","Private translation")
    assert 'SecretMarker' not in Local.parts
    assert sql("SELECT count(*) FROM background_jobs WHERE payload::text LIKE '%SecretMarker%'")=='0'
    assert sql("SELECT count(*) FROM public_search_pages WHERE path LIKE '%#review-%' OR path LIKE '%#reply-%'")=='0'
    print('PASS transactional publication, SSE, reviews, replies, shared memory, private local messages and indexing')
