"""MIRO_DM_TOPIC_TEST=1 python3 -B scripts/basket-postgres.py"""
import base64
import hashlib
import json
import secrets

import requests
import locale_fixture


def configure(env, sql):
    def respond(handler):
        assert handler.headers['X-Miro-Lane'] == 'interactive'
        req = json.loads(handler.rfile.read(int(handler.headers['content-length'])))
        packet = json.loads(req['messages'][-1]['content'])
        handler.server.calls.append(packet)
        text = json.dumps(handler.server.selection) if 'catalog' in packet else 'Ответ'
        body = json.dumps({'choices': [{'message': {'content': text}}]}).encode()
        handler.send_response(200)
        handler.send_header('Content-Length', str(len(body)))
        handler.end_headers()
        handler.wfile.write(body)

    locale_fixture.Local.do_POST = respond
    server = locale_fixture.configure(env, sql)
    server.calls = []
    server.selection = ['strizh']
    return server


def verify(sql, site, buyer, server):
    seller = '019af100-0000-7000-8000-000000000002'
    token = secrets.token_bytes(32)
    digest = hashlib.sha256(token).hexdigest()
    thread = sql(f"""
        UPDATE users SET is_seller=true,seller_status='approved' WHERE id='{seller}';
        INSERT INTO customer_sessions VALUES(decode('{digest}','hex'),'{seller}',
            now()+interval '10 minutes',now()+interval '30 days');
        UPDATE modules SET is_demo=false,status='published',seller_id='{seller}'
            WHERE slug IN ('indexnow','strizh');
        DELETE FROM module_docs_pages WHERE module_id IN
            (SELECT id FROM modules WHERE slug IN ('indexnow','strizh'));
        INSERT INTO module_docs_pages(module_id,slug,title,content_html,is_published)
            SELECT id,'guide',title,slug,true FROM modules WHERE slug IN ('indexnow','strizh');
        INSERT INTO module_docs_pages(module_id,slug,title,content_html,is_published)
            SELECT id,'secret','hidden','hidden',false FROM modules WHERE slug='strizh';
        INSERT INTO conversations(module_id,buyer_id,seller_id)
            SELECT id,'{buyer}',seller_id FROM modules WHERE slug='indexnow';
        SELECT id FROM conversations WHERE buyer_id='{buyer}' LIMIT 1
    """).splitlines()[-1]
    sql(f"""INSERT INTO direct_messages(conversation_id,sender_id,source_lang,body,created_at)
          SELECT '{thread}','{buyer}','ru','IndexNow '||i,now()-(31+i)*interval '1 day'
          FROM generate_series(1,31) i;
          INSERT INTO direct_messages(conversation_id,sender_id,source_lang,body)
          VALUES ('{thread}','{buyer}','ru','А в Стриже?')""")

    def ask():
        return requests.post(f'{site}/seller/messages/{thread}/assist',
            headers={'Origin': site}, json={'operation': 'draft_support'},
            cookies={'miropencart-customer': base64.urlsafe_b64encode(token).decode().rstrip('=')},
            timeout=10)

    data = ask().json()
    assert data['resumed'] and data['message_count'] == 30
    packet = server.calls[-1]
    lines = [json.loads(s) for s in packet['conversation'].splitlines()]
    assert len(lines) == 30 and lines[0]['text'] == 'IndexNow 29'
    assert lines[-1]['text'] == 'А в Стриже?'
    assert all(m['time'].endswith(' UTC') and m['role'] == 'buyer' for m in lines)
    assert packet['docs_passages'] and all(p['module']=='strizh' and 'strizh' in p['excerpt'] and 'hidden' not in p['excerpt'] for p in packet['docs_passages']), packet['docs_passages']
    assert [m['slug'] for m in packet['module_facts']] == ['strizh']
    sql(f"UPDATE direct_messages SET created_at=now() WHERE conversation_id='{thread}'")
    server.selection = ['strizh','indexnow']
    data = ask().json()
    assert not data['resumed'] and data['message_count'] == 32
    assert len(data['sources']) == 2
    server.selection = []
    assert ask().json()['modules'] == []
    assert not server.calls[-1]['docs_passages']
    server.selection = ['unknown']
    assert ask().status_code == 400
    assert 'catalog' in server.calls[-1]
    print('PASS 30-day window, resumed history, timestamps, product switch, comparison and scope')
