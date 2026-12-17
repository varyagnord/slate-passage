"""Loopback-only stream regression for MIRO_STREAM_TEST=1 python3 scripts/basket-postgres.py."""
import http.server
import json
import threading
import requests


class Completion(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers['content-length'])))
        assert self.path == '/chat/completions' and data['stream']
        assert data['messages'][1]['content'] == 'Hello [email]'
        self.send_response(200)
        self.send_header('Content-type', 'text/event-stream')
        self.end_headers()
        for part in ['One', 'Two']:
            payload = json.dumps({'choices': [{'delta': {'content': part}}]})
            self.wfile.write(f'data: {payload}\n\n'.encode())
            self.wfile.flush()
        self.wfile.write(b'data: [DONE]\n\n')


def configure(env):
    server = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Completion)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    env.update(DM_AI_ENABLED='1', DM_AI_KEY='test', DM_AI_MODEL='fixture',
               DM_AI_ENDPOINT=f'http://127.0.0.1:{server.server_port}/chat/completions')
    return server


def verify(owner, site):
    route = site + '/api/v1/writing/compose'
    payload = dict(private=True, operation='improve', text='Hello example@test.local')
    headers = {'Origin': site}
    assert requests.post(route, headers=headers, json=payload, timeout=8).status_code in (401, 403)
    assert owner.post(route, headers={'Origin': 'https://example.invalid'}, json=payload, timeout=8).status_code == 403
    assert owner.post(route, headers=headers, json=dict(payload, text='x'*4001), timeout=8).status_code == 400
    response = owner.post(route, headers=headers, json=payload, timeout=8)
    assert response.status_code == 200 and 'no-store' in response.headers['Cache-Control']
    assert [json.loads(v) for v in response.iter_lines()] == [{'delta': 'One'}, {'delta': 'Two'}, {'done': True}]
    print('PASS authenticated stream, limits, origin, redaction and EOF')
