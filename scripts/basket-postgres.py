"""Offline cart, activation and payment replay checks. Requires local PG19 image and debug binary."""

import os
import secrets
import socket
import subprocess
import tempfile

import time

from pathlib import Path


import requests

ROOT = Path.cwd()
APP = ROOT / "target/debug/miropencart-app"


def run():
    db = "miro-basket-" + secrets.token_hex(5)
    subprocess.run(["docker", "run", "--rm", "-d", "--name", db, "-p", "127.0.0.1::5432",
                    "-e", "POSTGRES_PASSWORD=fixture", "pgvector/pgvector:0.8.7-pg19-bookworm"],
                   check=True, stdout=subprocess.DEVNULL)
    proc = None
    stream_server = None
    with tempfile.TemporaryDirectory() as temp:
        try:

            pg = subprocess.check_output(["docker", "port", db, "5432/tcp"], text=True).strip()
            with socket.socket() as sock:
                sock.bind(("127.0.0.1", 0))
                port = sock.getsockname()[1]
            site = f"http://localhost:{port}"
            env = dict(MIRO_UNIFIED_CART="1",PATH=os.environ["PATH"], APP_PORT=str(port), APP_HOST="127.0.0.1",
                       DATABASE_URL=f"postgres://postgres:fixture@{pg}/postgres",
                       PRIMARY_ORIGIN=site, DOCS_ORIGIN=f"http://docs.localhost:{port}",
                       STATIC_DIR=str(ROOT / "crates/templates/static"),
                       RELEASE_DIR=temp+"/releases", MEDIA_DIR=temp+"/media", MONITOR_DIR=temp+"/monitor",
                       AUTH_SETTINGS_KEY=secrets.token_urlsafe(32))
            for _ in range(100):
                if subprocess.run(["docker","exec",db,"pg_isready","-h","127.0.0.1"], capture_output=True).returncode == 0:
                    break
                time.sleep(.15)
            env.update(CLOUDPAYMENTS_MODE="test",CLOUDPAYMENTS_PUBLIC_ID="test_fixture",CLOUDPAYMENTS_API_SECRET="local_test",CLOUDPAYMENTS_TEST_BUYER="019af100-0000-7000-8000-000000000003")
            import json
            env.update(MIROPENCART_ACTIVATION_ISSUERS=json.dumps({sku:dict(endpoint="https://127.0.0.1:1/fixture",signing_key="x"*32,test_domains=True) for sku in ("strizh","indexnow","social_login","index_now")}))
            def start_app():
                nonlocal proc
                proc = subprocess.Popen([APP], env=env, cwd=temp, stdout=subprocess.DEVNULL)
                for _ in range(100):
                    try:
                        if requests.get(site+"/readyz", timeout=1).ok:
                            return
                    except requests.ConnectionError:
                        pass
                    if proc.poll() is not None:
                        raise RuntimeError("fixture exited")
                    time.sleep(.15)
                raise RuntimeError("fixture readiness timeout")

            start_app()
            password = secrets.token_urlsafe(24)
            subprocess.run([APP, "set-admin-password", "alfa_it"], input=password, text=True,
                           cwd=temp, env=env, check=True, stdout=subprocess.DEVNULL)
            def post(client, path, **form):
                return client.post(site+path, data=form, headers={"Origin":site}, allow_redirects=False, timeout=5)

            owner = requests.Session()
            assert post(owner,"/admin/login",login="alfa_it",password=password).headers["Location"] == "/admin"
            assert owner.get(site+"/admin/payments/journal",allow_redirects=False).status_code==200
            admin=owner
            def sql(query):
                return subprocess.check_output(["docker","exec",db,"psql","-XAt","-U","postgres","-v","ON_ERROR_STOP=1","-c",query],text=True).strip()
            import hashlib,base64
            user="019af100-0000-7000-8000-000000000003"
            raw=secrets.token_bytes(32)
            digest=hashlib.sha256(raw).hexdigest()
            print(sql(f"select role_code from users where id='{user}'; update users set email_verified_at=now() where id='{user}';insert into customer_sessions values(decode('{digest}','hex'),'{user}',now()+interval '10 minutes',now()+interval '30 days')"))
            owner=requests.Session()
            owner.cookies.set('miropencart-customer',base64.urlsafe_b64encode(raw).decode().rstrip('='))
            if os.environ.get("MIRO_MESSAGES_TEST") == "1":
                module = sql("update modules set is_demo=false,status='published',checkout_ready=true where slug='indexnow'; select id from modules where slug='indexnow'").splitlines()[-1]
                subprocess.run(["node", "scripts/messages-test.cjs"], input=json.dumps([site, owner.cookies.get_dict(), module]), text=True, check=True)
                return
            if os.environ.get("MIRO_DM_TOPIC_TEST") == "1":
                import dm_topic_fixture
                proc.terminate()
                proc.wait(timeout=10)
                stream_server = dm_topic_fixture.configure(env, sql)
                start_app()
                dm_topic_fixture.verify(sql, site, user, stream_server)
                return
            if os.environ.get("MIRO_LOCALE_TEST") == "1":
                import locale_fixture
                proc.terminate()
                proc.wait(timeout=10)
                stream_server = locale_fixture.configure(env, sql)
                start_app()
                locale_fixture.verify(sql, site, user)
                return
            if os.environ.get("MIRO_STREAM_TEST") == "1":
                import compose_stream_fixture
                sql("INSERT INTO ai_settings (settings) VALUES (jsonb_build_object('writing',true)) ON CONFLICT(singleton) DO UPDATE SET settings=excluded.settings")
                proc.terminate()
                proc.wait(timeout=10)
                stream_server = compose_stream_fixture.configure(env)
                start_app()
                compose_stream_fixture.verify(owner, site)
                return
            print(sql("select slug,is_free,is_demo,status,price_kopecks from modules where slug in ('strizh','indexnow');select cards from acquiring_routes where provider='cloudpayments'"))
            # Seed the original version before making the fixture listing public.
            Path(env["RELEASE_DIR"]).mkdir(exist_ok=True,parents=True)
            import io, re, zipfile
            buffer = io.BytesIO()
            with zipfile.ZipFile(buffer, "w") as archive:
                archive.writestr("upload/readme.txt", "fixture")
            data = buffer.getvalue()
            Path(env["RELEASE_DIR"],"fixture.zip").write_bytes(data)
            sql(f"""
            UPDATE modules SET title=slug,protection_type='none',activation_sku=null,domain_policy='required_at_checkout',checkout_ready=true,seller_id='019af100-0000-7000-8000-000000000001',current_version='1.0.0' WHERE slug IN ('strizh','indexnow');
            INSERT INTO module_releases(module_id,version,storage_key,file_size_bytes,sha256_hex,release_status,security_scan_status)
            SELECT id,current_version,'fixture.zip',{len(data)},'{hashlib.sha256(data).hexdigest()}','approved','clean' FROM modules WHERE slug IN ('strizh','indexnow');
            """)
            sql("update acquiring_routes set cards=true where provider='cloudpayments';update modules set activation_sku=slug,is_demo=false,status='published',is_free=false,price_kopecks=100000 where slug in ('indexnow','strizh')")
            owner.cookies.set('miro_cart','strizh,indexnow')
            admin.cookies.set("miro_cart","strizh,indexnow")
            preview=admin.get(site+"/cart?preview",allow_redirects=False)
            assert preview.status_code==200 and "data-preview" in preview.text
            assert "data-preview" not in owner.get(site+"/cart?preview").text
            for enabled, expected in [('false',1),('true',2)]:
                sql(f"UPDATE modules SET test_copy={enabled} WHERE slug='strizh'")
                assert owner.get(site+'/cart').text.count('data-test autocomplete') == expected
            for path in ['/cart?list','/cart','/checkout/strizh','/en/cart']:
                resp=owner.get(site+path,allow_redirects=False)
                print(path,resp.status_code,resp.headers.get('Location'),resp.text.count('data-cart-row'),resp.text.count('data-basket-submit'),resp.headers.get('cache-control'))
                assert resp.status_code==200
                if '?' not in path:assert 'data-basket-submit' in resp.text,resp.text[0:100]
            print('PASS signed cart')
            if os.environ.get("MIRO_BROWSER_TEST") == "1":
                import json
                subprocess.run(["node", "scripts/basket-browser.cjs"], check=True, text=True,
                               input=json.dumps([site, owner.cookies.get_dict()]))
            env.update(MSPOS_ONLY_TERMINAL="local_stub",MSPOS_ACCEPTANCE="ofd_verified_no_provider_receipts",MSPOS_MAIL="site",MSPOS_DEVICE_SECRET=secrets.token_hex(32),MOCK_CUSTOMER=owner.cookies.get("miropencart-customer"))
            sql(f"""
            UPDATE card_sales SET scope='public',own=true;
            UPDATE mspos_control SET mode='mspos',catalog=true,terminal='local_stub',alive_until=now()+interval '1 hour';
            WITH o AS (INSERT INTO orders(buyer_id,provider,total_kopecks,status) VALUES('{user}','cloudpayments',1000,'refunded') RETURNING id),
            c AS (INSERT INTO cloudpayments_orders(order_id,email,is_test,fiscal_source) SELECT id,'test@example.org',false,'mspos' FROM o RETURNING order_id)
            INSERT INTO mspos_jobs(order_id,kind,amount,operation,terminal,body,claimed_at,proof,ofd_at)
            SELECT order_id,k,1000,op,'local_stub','{{}}',now(),'{{}}',now() FROM c CROSS JOIN (VALUES('Income','sale'),('IncomeReturn','cloud:99999')) kind(k,op);
            """)
            print(sql("select slug,status,download_source,checkout_ready,release_status,security_scan_status from modules m join module_releases r on r.module_id=m.id where m.slug in ('strizh','indexnow')"))
            output = subprocess.run(
                ["scripts/miro-cargo", "test", "--locked", "-p", "miropencart-app",
                 "routes::basket::one_", "--", "--ignored", "--test-threads=1"],
                env={**{k: os.environ[k] for k in ("HOME", "RUSTUP_HOME", "CARGO_HOME") if k in os.environ}, **env},
                text=True, stdout=subprocess.PIPE,
            )
            print(output.stdout)
            output.check_returncode()
            assert "test routes::basket::one_cart_placement ... ok" in output.stdout
            order = sql("SELECT order_id FROM cloudpayments_refunds WHERE transaction_id='77331199092'")
            assert order
            # A seller's new policy must not revoke a purchased entitlement.
            sql("UPDATE modules SET test_copy=false WHERE slug IN ('strizh','indexnow')")
            page = owner.get(site + "/account/orders/" + order, timeout=5, allow_redirects=False)
            assert page.status_code == 200, page.status_code
            assert 'stage.two.ru' in page.text
            def license_path(domain):
                item = sql(f"SELECT i.id FROM order_items i JOIN modules m ON m.id=i.module_id WHERE m.slug='strizh' AND i.order_id='{order}' AND i.bound_domains[1]='{domain}'")
                return '/account/licenses/'+item+'/test-domain'
            add = license_path("shop.ru")
            fields = dict(main="shop.ru",test="https://www.stage.shop.ru/",confirm="yes")
            assert post(requests.Session(),add,**fields).status_code==401
            assert owner.post(site+add,data=fields,headers={"Origin":"https://other.invalid"}).status_code==403
            assert post(owner,license_path("two.ru"),main="two.ru",test="extra.ru",confirm="yes").status_code==404
            assert post(owner,add,main="shop.ru",test="www.shop.ru",confirm="yes").status_code==400
            saved=post(owner,add,**fields)
            assert saved.status_code==303, saved.status_code
            assert post(owner,add,**fields).status_code==400
            assert 'stage.shop.ru' in owner.get(site+'/account').text
            assert 'stage.shop.ru' in owner.get(site+'/account/orders/'+order).text
            assert sql(f"SELECT count(*) FROM marketplace_activation_events a JOIN order_items i ON i.id=a.item_id WHERE i.order_id='{order}' AND domain='stage.shop.ru' AND kind='grant'")=='1'
            if os.environ.get('MIRO_BROWSER_TEST'):
                subprocess.run(['node','scripts/license-browser.cjs'],check=True,text=True,input=json.dumps([site,owner.cookies.get_dict(),order]))
            print('PASS test domain activation, normalization, CSRF, ownership, replay and refund')
            links = re.findall(r'href="(/module/(?:strizh|indexnow)/download/[0-9a-f-]+)"', page.text)
            assert len(set(links)) == 2, links
            for link in set(links):
                assert requests.get(site + link, timeout=5, allow_redirects=False).status_code == 404
                download = owner.get(site + link, timeout=5, allow_redirects=False)
                assert download.status_code == 200, download.status_code
                with zipfile.ZipFile(io.BytesIO(download.content)) as archive:
                    assert archive.read("upload/readme.txt") == b"fixture"
            print("PASS both paid downloads after partial refund, anonymous requests rejected")
            if os.environ.get('MIRO_BROWSER_TEST') == '1':
                sql(f"UPDATE users SET is_seller=true,seller_status='approved',role_code='seller' WHERE id='{user}'; UPDATE modules SET seller_id='{user}',title='IndexNow для OpenCart',status='published' WHERE slug='indexnow'")
                subprocess.run(['node','scripts/author-dashboard.cjs'],check=True,text=True,input=json.dumps([site,owner.cookies.get_dict()]))
        finally:
            if stream_server:
                stream_server.shutdown()
                stream_server.server_close()
            if proc:
                proc.terminate()
                proc.wait(timeout=10)
            subprocess.run(["docker","rm","-f",db],stdout=subprocess.DEVNULL,check=True)


if __name__ == "__main__":
    run()
