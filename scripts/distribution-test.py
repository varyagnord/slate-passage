"""Run against local Docker images only. Creates and removes its own isolated database."""
from urllib.parse import urlencode
import xml.etree.ElementTree as ET
import base64
import hashlib
import re
import json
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


def request(form=None, source=origin, auth=True, endpoint=None):
    args = ["exec", site, "curl", "-siS", "--max-time", "10",
            "-H", "Host: miropencart.ru", "-H", "Origin: " + source]
    if auth:
        args.extend(["-b", "__Host-miropencart-admin=" + token])
    if form:
        args.extend(["-d", form])
    return docker(*args, "http://127.0.0.1:8080" + endpoint if endpoint else path)


def order_checks():
    order="00000000-0000-4000-8000-000000000081"
    path="/account/orders/"+order
    buyer="00000000-0000-4000-8000-000000000082"
    sql(f"""INSERT INTO users(id,username,display_name,ref_code,email,email_verified_at)
    VALUES('{buyer}','fixture_order','Покупатель','order-fixture','buyer@example.invalid',now());
    INSERT INTO customer_sessions VALUES(decode('{digest}','hex'),'{buyer}',now()+interval '10 minutes',now()+interval '1 day');
    INSERT INTO orders (id,buyer_id,total_kopecks,provider,status,fiscal_receipt_status)
    VALUES('{order}','{buyer}',1000,'cloudpayments','pending','pending_payment');
    INSERT INTO cloudpayments_orders(order_id,smoke,is_test,email,terminal_public_id,fiscal_source)
    VALUES('{order}',true,false,'buyer@example.invalid','isolated','mspos');
    UPDATE modules SET slug='store-contact-schema',title='Визитка магазина в Schema.org' WHERE id=(SELECT id FROM modules LIMIT 1);
    INSERT INTO order_items(order_id,module_id,seller_id,qty,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,builtin_license,activation_mode,pending_slots,sale_legal_model)
    SELECT '{order}',id,seller_id,1,1000,1000,0,1000,false,'deferred',1,'direct_platform' FROM modules WHERE slug='store-contact-schema';""")
    def get(state,hint="",fragment=False):
        args=["exec",site,"curl","-siS","-H","Host: miropencart.ru","-b","__Host-miropencart-customer="+token]
        if fragment:
            args.extend(["-H","HX-Request: true"])
        page=docker(*args,"http://127.0.0.1:8080"+path+hint)
        assert b" 200 " in page.splitlines()[0] and b"no-store" in page, page[:180]
        assert ('data-order-state="'+state+'"').encode() in page, page[:150]
        assert (b"<html" not in page)==fragment
        assert (b"data-order-pay" in page)==(state in ("ready","unavailable"))
        return page
    assert b'data-order-state' not in request(endpoint=path,auth=False)
    guest=request(auth=False,endpoint="/exchange")
    member=docker("exec",site,"curl","-siS","-H","Host: miropencart.ru","-b","__Host-miropencart-customer="+token,
                  "http://127.0.0.1:8080/exchange")
    for page in [guest,member]:
        assert b'href="#tasks"' in page and b'id="tasks"' in page
        assert b'href="/exchange#tasks" aria-current="page"' in page
        assert b'name="oc_version" value=' not in page and b'exchange-create-form' not in page
    assert b'href="/auth/login?next=/exchange/new"' in guest
    assert b'href="/exchange/new"' in member
    guest_new=request(auth=False,endpoint="/exchange/new")
    assert b'exchange-create-form' in guest_new and b'href="/auth/login?next=/exchange/new"' in guest_new
    submit="Опубликовать задачу".encode()
    assert submit not in guest_new
    task_form=dict(title="Обновить фильтр",summary="Проверить фильтрацию товаров по наличию",
                   budget_min_rub=500,budget_max_rub=1500,deadline_days=3,settlement_mode="agent_transfer")
    denied=request(urlencode(task_form),auth=False,endpoint="/exchange/tasks")
    assert b' 401 ' in denied.splitlines()[0],denied[:100]
    create=docker("exec",site,"curl","-siS","-H","Host: miropencart.ru","-b","__Host-miropencart-customer="+token,
                  "http://127.0.0.1:8080/exchange/new")
    assert b" 200 " in create.splitlines()[0] and b'exchange-create-form' in create
    assert b'action="/exchange/tasks"' in create and submit in create
    owner="019af100-0000-7000-8000-000000000001"
    sql(f"""INSERT INTO exchange_tasks(slug,buyer_id,title,summary,spec_markdown,budget_min_kopecks,budget_max_kopecks,settlement_mode)
        VALUES ('task-demo','{buyer}','Обновить каталог','Настроить фильтр по наличию товаров','Описание',50000,250000,'agent_transfer'),
               ('task-work','{owner}','Проверить заказы','Отправить заказ в 1С без повторов','Описание',60000,300000,'agent_transfer');
        INSERT INTO exchange_bids(task_id,executor_id,price_kopecks,days,pitch)
        SELECT id,'{owner}',120000,3,'Покажу работу фильтра на копии магазина' FROM exchange_tasks WHERE slug='task-demo';""")
    # Only genuinely public tasks enter the translation worker and sitemap.
    task="/exchange/tasks/task-demo"
    sql("UPDATE exchange_tasks SET visible_to_all_at=now()+interval '1 hour' WHERE slug='task-demo'")
    assert sql(f"SELECT count(*) FROM translated_locale_inputs WHERE path='{task}'")==b"0"
    sql("UPDATE exchange_tasks SET visible_to_all_at=now()-interval '1 minute',is_private_nda=true WHERE slug='task-demo'")
    assert sql(f"SELECT count(*) FROM public_search_pages WHERE path='{task}'")==b"0"
    sql(f"""UPDATE exchange_tasks SET is_private_nda=false WHERE slug='task-demo';
        INSERT INTO public_locale_texts(on_docs,path,lang,revision,title,summary,body_html,fields,updated_at)
        SELECT false,path,'en',md5(content::text),'Catalog refresh','Stock filter','',
        jsonb_build_object('brief','Update inventory'),now() FROM translated_locale_inputs WHERE path='{task}'""")
    assert sql(f"SELECT count(*) FROM public_search_pages WHERE path='{task}' AND lang='en'")==b"1"
    rendered=request(auth=False,endpoint="/en"+task)
    assert b"Catalog refresh" in rendered and b"Update inventory" in rendered, rendered[:180]
    sql("UPDATE exchange_tasks SET spec_markdown='Другой текст' WHERE slug='task-demo'")
    assert sql(f"SELECT count(*) FROM public_locale_ready WHERE path='{task}'")==b"0"
    sql(f"""INSERT INTO forum_topics(category_id,author_id,slug,title,body_html)
        SELECT id,'{buyer}','locale-fixture','Тема','<p>Вопрос</p>' FROM forum_categories LIMIT 1""")
    revision="SELECT revision FROM public_search_pages WHERE path LIKE '/forum/%/locale-fixture' AND lang='ru'"
    before=sql(revision)
    sql(f"""INSERT INTO forum_posts(topic_id,author_id,body_html)
        SELECT id,'{owner}','<p>Ответ</p>' FROM forum_topics WHERE slug='locale-fixture'""")
    assert before and sql(revision)!=before
    assert sql("SELECT count(*) FROM translated_locale_inputs WHERE path LIKE '%/locale-fixture#post-%'")==b"1"
    assert sql("SELECT count(*) FROM public_search_pages WHERE path LIKE '%/locale-fixture#post-%'")==b"0"
    sql("UPDATE forum_posts SET hidden=true WHERE topic_id=(SELECT id FROM forum_topics WHERE slug='locale-fixture')")
    assert sql(revision)==before
    sql("DELETE FROM forum_topics WHERE slug='locale-fixture'")
    print("PASS public translation boundaries, localized task and forum revision")
    def detail(slug):
        return docker("exec",site,"curl","-siS","-H","Host: miropencart.ru","-b","__Host-miropencart-customer="+token,
                      "http://127.0.0.1:8080/exchange/tasks/"+slug)
    # Real conversion and access checks, confined to this disposable database.
    jpeg="_9j_4AAQSkZJRgABAQAAAQABAAD_2wBDAAMCAgICAgMCAgIDAwMDBAYEBAQEBAgGBgUGCQgKCgkICQkKDA8MCgsOCwkJDRENDg8QEBEQCgwSExIQEw8QEBD_2wBDAQMDAwQDBAgEBAgQCwkLEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBD_wAARCAAgADADAREAAhEBAxEB_8QAFQABAQAAAAAAAAAAAAAAAAAAAAn_xAAUEAEAAAAAAAAAAAAAAAAAAAAA_8QAFgEBAQEAAAAAAAAAAAAAAAAAAAYJ_8QAFBEBAAAAAAAAAAAAAAAAAAAAAP_aAAwDAQACEQMRAD8Anu1TQ4AAAAAAAAAAAAAAAAAAAAAAD__Z"
    def publish_page(page):
        return docker("exec",site,"curl","-siS","-H","Host: miropencart.ru","-H","Origin: "+origin,
            "-b","__Host-miropencart-customer="+token,"--data",urlencode(dict(title="Добавить схему",
            summary="Настроить фильтр по наличию товаров",budget_min_rub=500,budget_max_rub=1500,
            deadline_days=3,settlement_mode="agent_transfer",illustrations=json.dumps([page]))),
            "http://127.0.0.1:8080/exchange/tasks")
    assert b" 400 " in publish_page("invalid")[:50]
    created=publish_page(jpeg)
    match=re.search(rb"/exchange/tasks/(task-[a-f0-9]{10})",created)
    assert match,created[:120]
    demo=match.group(1).decode()
    assert b'/preview/1' in detail(demo)
    page=detail(demo+"/preview/1")
    assert b'image/avif' in page and b'ftypavif' in page
    assert b' 404 ' in detail(demo+"/preview/2")[:50]
    sql(f"UPDATE exchange_tasks SET status='in_deal' WHERE slug='{demo}'")
    assert b'image/avif' in detail(demo+"/preview/1")
    assert b' 404 ' in request(auth=False,endpoint="/exchange/tasks/"+demo+"/preview/1")[:50]
    sql(f"UPDATE exchange_tasks SET is_private_nda=true WHERE slug='{demo}'")
    assert b' 404 ' in detail(demo+"/preview/1")[:50]
    sql(f"DELETE FROM exchange_tasks WHERE slug='{demo}'")
    customer=detail("task-demo")
    developer=detail("task-work")
    assert "Техническое задание".encode() in developer
    assert b'bid-submit-form' not in customer and "Выбрать исполнителя".encode() in customer, customer[:100]
    assert b'bid-submit-form' in developer and "Предложить решение".encode() in developer, developer[:100]
    assert b'next=/exchange/tasks/task-work' in request(auth=False,endpoint="/exchange/tasks/task-work")
    sql("DELETE FROM exchange_tasks WHERE slug IN ('task-demo','task-work')")
    assert b'data-widget' not in get("ready")
    sql(f"UPDATE cloudpayments_orders SET embedded=true WHERE order_id='{order}'")
    assert b'data-widget' in get("ready")
    sql(f"UPDATE cloudpayments_orders SET embedded=false WHERE order_id='{order}'")
    get("checking","?payment=success")
    get("checking","?payment=fail",True)
    get("unavailable","?payment=unavailable")
    sql(f"UPDATE orders SET status='failed' WHERE id='{order}'")
    get("failed","?payment=success")
    sql(f"UPDATE orders SET status='paid',paid_at=now(),external_payment_id='775551',fiscal_receipt_status='submitted' WHERE id='{order}'")
    get("paid","?payment=fail",True)
    sql(f"""INSERT INTO cloudkassir_receipts(id,order_id,kind,amount_kopecks,fiscal_number,document_number,
        fiscal_sign,receipt_url,source,confirmed_at) VALUES('fixture-mspos','{order}','Income',1000,
        '0000000000000000','987','1000000000','https://cash-ntt.kontur.ru/','mspos',now())""")
    paid=get("paid","?payment=fail")
    import html
    assert "https://cash-ntt.kontur.ru/?fnSerialNumber=0000000000000000&fiscalDocumentNumber=987&fiscalSignature=1000000000" in html.unescape(paid.decode())
    # Equal proceeds in another bank or on another Sber account must not match.
    assert sql(f"SELECT sum(gross) FROM cp_expected WHERE sale='{order}'")==b'1000'
    alternate=hashlib.sha256(("bank-account-v1/044030653/"+second).encode()).hexdigest()
    postings=[]
    for bank,source in (("tbank",alternate),("sber","b"*64),("sber",pin)):
        sql(f"""WITH s AS (INSERT INTO payout_bank_statements(bank,source_digest,beneficiary,reference,as_of,closing,digest,actor,bank_api)
            VALUES('{bank}','{source}','','fixture',now(),970,'fixture','019af100-0000-7000-8000-000000000001',true) RETURNING *)
            INSERT INTO payout_bank_postings(statement_id,bank,source_digest,beneficiary,operation,booked_at,direction,currency,amount,counterparty_digest,counterparty_inn)
            SELECT id,bank,source_digest,'','fixture',now(),'credit','RUB',970,'fixture','1234567890' FROM s""")
        postings.append(sql(f"SELECT id FROM payout_bank_postings WHERE source_digest='{source}'").decode())
    treasury=request(endpoint="/admin/treasury")
    assert [v.encode() in treasury for v in postings]==[False,False,True]
    day=sql("select (now() at time zone 'Europe/Moscow')::date").decode()
    data="batch_id,settled_on,transaction_id,order_id,kind,gross_kopecks,fee_kopecks,net_kopecks\n"
    data+=f"sample,{day},775551,{order},payment,1000,30,970"
    for posting,status in zip(postings[:2]+["auto",postings[-1]],(400,400,303,400)):
        r=docker("exec",site,"curl","-siS","-H","Host: miropencart.ru","-H","Origin: "+origin,
            "-b","__Host-miropencart-admin="+token,"-F","payer=1234567890","-F","posting="+posting,
            "--form-string","csv="+data,"http://127.0.0.1:8080/admin/treasury")
        assert str(status).encode() in r.splitlines()[0], r[:100]
    assert sql("SELECT net FROM cp_summary WHERE batch='sample'")==b'970'
    sql(f"""INSERT INTO payout_bank_postings(statement_id,bank,source_digest,beneficiary,operation,booked_at,direction,currency,amount,counterparty_digest,counterparty_inn)
        SELECT id,bank,source_digest,'','other',now(),'credit','RUB',57145,'fixture','7710140679'
        FROM payout_bank_statements WHERE source_digest='{pin}'""")
    other=sql(f"SELECT id FROM payout_bank_postings WHERE source_digest='{pin}' AND operation='other'").decode()
    report="Номер;Сайт;# заказа;Тип;Сумма операции;Валюта;Сумма комиссии;Сумма возмещения;Валюта возмещения;Дата возмещения;Статус;Сумма НДС (сверху) к сумме комиссии;Банк\n"
    report+="775552;opencarter;other;Оплата;600,00;RUB;23,40;571,45;RUB;"+".".join(day.split("-")[::-1])+";Завершена;5,15;TBank"
    def send(suffix,*fields):
        return docker("exec",site,"curl","-siS","-H","Host: miropencart.ru","-H","Origin: "+origin,
            "-b","__Host-miropencart-admin="+token,*fields,"http://127.0.0.1:8080/admin/treasury"+suffix).splitlines()[0]
    for _ in range(2):
        assert b' 303 ' in send("/reports","--form-string","reports="+report)
    assert b'opencarter' in request(endpoint="/admin/treasury")
    assert b' 303 ' in send("","-F","payer=7710140679","-F","posting="+other)
    assert sql(f"SELECT income FROM cp_summary WHERE batch='api-{other}'")==b'60000'
    for value,code in (("571,45",400),("600,00",303),("600,00",400)):
        fields=urlencode({"rubles":value,"batch":"api-"+other,"verified":"yes"})
        assert str(code).encode() in request(fields,endpoint="/admin/treasury/review").splitlines()[0]
    route="/admin/treasury/destination"
    change=f"revision=0&verified=yes&choice=tbank/{alternate}"
    assert b" 403 " in request(change,"https://example.invalid",endpoint=route).splitlines()[0]
    assert b" 400 " in request(change.replace(alternate,"c"*64),endpoint=route).splitlines()[0]
    assert b" 303 " in request(change,endpoint=route).splitlines()[0]
    assert b" 400 " in request(f"revision=0&verified=yes&choice=sber/{pin}",endpoint=route).splitlines()[0]
    page=request(endpoint="/admin/treasury")
    assert postings[0].encode() in page and second.encode() not in page
    assert sql("SELECT posting FROM cp_batches WHERE batch='sample'").decode()==postings[-1]
    print("PASS change of validated bank, CSRF, stale revision, original batch preserved")
    print("PASS Sber pinned account, foreign bank, forged posting, replay and live restricted order")
    endpoint="/admin/payments/refunds?order="+order
    receipt = {"Items":[{"price":10,"quantity":1,"amount":10}],"amounts":{"electronic":10}}
    payload = json.dumps({"cloudpayments":{"customerReceipt":receipt}})
    sql(f"""UPDATE orders SET fiscal_receipt_payload='{payload}' WHERE id='{order}';
    INSERT INTO cloudpayments_refund_requests(id,order_id,actor_id,amount_kopecks,prior_refunded_kopecks,status,transaction_id)
    VALUES(gen_random_uuid(),'{order}','019af100-0000-7000-8000-000000000001',1000,0,'sent','775552');""")
    pending=request(endpoint=endpoint)
    assert b'data-tracking="true"' in pending and '0 ₽'.encode() in pending and 'Бесплатно'.encode() not in pending, pending[:150]
    assert b'name="request_id"' not in pending
    import hmac
    body=urlencode(dict(InvoiceId=order, PaymentTransactionId="775551",TransactionId="775552",
                        Amount="10.00", OperationType="Refund", DateTime="2026-12-16 16:00:00"))
    signature=base64.b64encode(hmac.digest(b"isolated",body.encode(),"sha256")).decode()
    for _ in range(2):
        result=docker("exec",site,"curl","-siS","-H","Host: miropencart.ru","-H","Content-HMAC: "+signature,
                      "-d",body,"http://127.0.0.1:8080/webhooks/cloudpayments/refund")
        assert b'"code":0' in result, result[-250:]
    assert sql(f"SELECT count(*) FROM mspos_jobs WHERE order_id='{order}' AND kind='IncomeReturn'")==b'1'
    assert sql(f"SELECT status FROM cloudpayments_refund_requests WHERE order_id='{order}'")==b'confirmed'
    assert sql(f"SELECT count(*) FROM ledger_entries WHERE order_id='{order}' AND entry_type='refund_debit'")==b'1'
    assert 'Ожидаем формирования чека'.encode() in request(endpoint=endpoint)
    sql(f"UPDATE mspos_jobs SET claimed_at=now(), proof='{{}}' WHERE order_id='{order}'")
    assert 'Ждём подтверждения ОФД'.encode() in request(endpoint=endpoint)
    sql(f"UPDATE mspos_jobs SET ofd_at=now(),delivery='ofd' WHERE order_id='{order}'")
    assert b'data-tracking="false"' in request(endpoint=endpoint)
    print("PASS refund status, duplicate Refund webhook, single ledger entry and MSPOS job")
    sql(f"UPDATE orders SET status='refunded',fiscal_receipt_status='refund_confirmed' WHERE id='{order}'")
    get("refunded","?payment=success")
    assert sql(f"SELECT count(*),sum(gross) FROM cp_expected WHERE sale='{order}'")==b'2|0'
    print("PASS authenticated order, untrusted redirects, fragment and terminal states")


def fiscal_checks():
    endpoint = "/admin/payments/fiscal"
    def change(rev, mode, code=303, **args):
        line = request(urlencode(dict(mode=mode, revision=rev)), endpoint=endpoint, **args).splitlines()[0]
        assert str(code).encode() in line, (rev,mode,line)
    def panel():
        page=request(endpoint="/admin/payments")
        assert b" 200 " in page.splitlines()[0] and b"no-store" in page, page[:180]
        assert all(m in page for m in [b"MSPOS-K", b"CloudKassir", "Cloud-Чеки".encode()])
        return page
    panel()
    display="/admin/payments/display"
    mode="revision=0&display=widget"
    assert b' 403 ' in request(mode,"https://invalid.example",endpoint=display).splitlines()[0]
    assert b' 303 ' in request(mode,endpoint=display).splitlines()[0]
    assert b' 400 ' in request(mode,endpoint=display).splitlines()[0]
    assert b' 303 ' in request("revision=1&display=hosted",endpoint=display).splitlines()[0]
    change(0, "pause", 403, source="https://invalid.example")
    change(0, "pause")
    change(0, "cloud_checks", 400)
    change(1, "mspos", 400)
    change(1, "configured", 400)
    change(1, "cloud_checks")
    change(2, "cloud_kassir_own_kkt", 400)
    change(2, "pause")
    change(3, "cloud_kassir_own_kkt")
    change(4, "pause")
    sql("UPDATE mspos_control SET terminal='isolated',alive_until=now()+interval '60 seconds'")
    change(5, "mspos")
    sql("UPDATE acquiring_routes SET cards=true WHERE provider='cloudpayments'")
    active=panel()
    assert "Оплаты включены · закрытая проверка".encode() in active
    assert b'value="pause"' in active and "Приостановить новые оплаты".encode() in active
    assert "✓ Выбрано".encode() in active
    sales="/admin/payments/sales"
    assert sales.encode() in active
    off="revision=0&scope=off"
    assert b" 403 " in request(off,"https://invalid.example",endpoint=sales).splitlines()[0]
    assert b" 422 " in request("revision=0&scope=public&authors=on",endpoint=sales).splitlines()[0]
    for invalid in ("inherit","unknown","public&own=on","public&ip=on","public&ooo=on","public&npd=on","public"):
        assert b" 400 " in request("revision=0&scope="+invalid,endpoint=sales).splitlines()[0]
    assert b" 303 " in request(off,endpoint=sales).splitlines()[0]
    assert "выключен владельцем".encode() in panel()
    assert b" 400 " in request(off,endpoint=sales).splitlines()[0]
    assert b" 303 " in request("revision=1&scope=smoke&own=on",endpoint=sales).splitlines()[0]
    assert "закрытая проверка".encode() in panel()
    assert sql("SELECT count(*) FROM card_sales_history")==b"2"
    sql("UPDATE acquiring_routes SET cards=false WHERE provider='cloudpayments'")
    assert "Оплата картой отключена".encode() in panel()
    sql("UPDATE acquiring_routes SET cards=true WHERE provider='cloudpayments'")
    sql("UPDATE mspos_control SET alive_until=now()-interval '1 second'")
    assert "MSPOS-K не подтвердила готовность".encode() in panel()
    change(6, "pause")
    sql("UPDATE mspos_control SET alive_until=now()-interval '1 second'")
    paused=panel()
    assert "Приём оплат приостановлен".encode() in paused
    assert b'value="pause"' not in paused and "Включить Cloud-Чеки".encode() in paused
    assert "Включить MSPOS-K".encode() not in paused
    change(7, "mspos", 400)
    assert sql("SELECT mode||revision FROM mspos_control")==b"pause7"
    assert sql("SELECT count(*) FROM mspos_audit")==b"7"
    print("PASS fiscal routes, stale forms, origin, audit and expired heartbeat")


def admin_stream_checks():
    for endpoint in ("/admin/ops/stream", "/admin/newsletter/stream", "/admin/newsroom/stream"):
        denied = request(auth=False, endpoint=endpoint)
        assert b" 303 " in denied.splitlines()[0] and b"text/event-stream" not in denied
        # The stream deliberately stays open. Check its first event before disconnect.
        response = subprocess.run(["docker", "exec", site, "curl", "-isN", "--max-time", "2",
            "-H", "Host: miropencart.ru", "-b", "__Host-miropencart-admin=" + token,
            "http://127.0.0.1:8080" + endpoint], capture_output=True, timeout=10)
        assert response.returncode == 28 and b" 200 " in response.stdout.splitlines()[0], endpoint
        assert b"text/event-stream" in response.stdout and b"event: connected" in response.stdout, endpoint
    print("Admin SSE session isolation and initial events OK")


def newsroom_checks():
    endpoint = "/admin/newsroom"
    page = request(endpoint=endpoint)
    assert b" 200 " in page.splitlines()[0] and b"no-store" in page
    assert b"newsroom@miropencart.ru" in page
    def post(**fields):
        return request(urlencode(fields), endpoint=endpoint).splitlines()[0]
    assert b" 403 " in request("action=preview&revision=1","https://example.invalid",endpoint=endpoint).splitlines()[0]
    assert b" 303 " in request("action=preview&revision=1",auth=False,endpoint=endpoint).splitlines()[0]
    revision=int(sql("SELECT revision FROM newsroom"))
    config=json.loads(sql("SELECT config FROM newsroom"))
    form={k:("true" if v is True else v) for k,v in config.items() if v is not False}
    form.update(action="save",revision=revision,senders="digest@example.org",mail="true")
    assert b" 400 " in post(**form)
    password=secrets.token_urlsafe(16)
    assert b" 303 " in post(**form,password=password)
    assert b" 409 " in post(**form,password=password)
    assert password.encode() not in request(endpoint=endpoint)
    assert sql("SELECT mail_secret IS NOT NULL AND NOT(config ? 'password') FROM newsroom")==b"t"
    assert b" 400 " in post(**dict(form,revision=revision+1,host="imap.yandex.ru"))
    assert b" 400 " in post(**dict(form,revision=revision+1,links="https://invalid.example/path"))
    form.pop("mail")
    assert b" 303 " in post(**dict(form,revision=revision+1,forget_password="on"))
    assert sql("SELECT mail_secret IS NULL FROM newsroom")==b"t"
    before=sql("SELECT count(*) FROM ai_blog_drafts")
    assert b" 303 " in post(action="preview",revision=revision+2)
    assert sql("SELECT count(*) FROM newsroom_runs WHERE mode='preview'")==b"1"
    for _ in range(35):
        if sql("SELECT status FROM newsroom_runs WHERE mode='preview'")==b'done':
            break
        time.sleep(1)
    else:
        raise RuntimeError("offline collection did not finish")
    assert sql("SELECT count(*) FROM ai_blog_drafts")==before
    assert sql("WITH a AS (INSERT INTO newsroom_runs(owner_id,revision,mode,status) SELECT owner_id,revision,'daily','done' FROM newsroom ON CONFLICT DO NOTHING RETURNING id) SELECT count(*) FROM a")==b"1"
    assert sql("WITH a AS (INSERT INTO newsroom_runs(owner_id,revision,mode,status) SELECT owner_id,revision,'daily','done' FROM newsroom ON CONFLICT DO NOTHING RETURNING id) SELECT count(*) FROM a")==b"0"
    print("Newsroom permissions, encryption, revision checks and daily idempotence OK")


def provider_checks():
    endpoint = "/admin/ai/providers"
    def post(**fields):
        return request(urlencode(fields), endpoint=endpoint).splitlines()[0]

    page = request(endpoint="/admin/ai")
    assert b" 200 " in page.splitlines()[0] and b"no-store" in page
    assert b"profile-giga" in page and b"profile-cloud" in page and b"profile-alice" in page
    safe = dict(revision=1, action="switch", translations="easy", editorial="easy")
    assert b" 403 " in request(urlencode(safe),"https://example.invalid",endpoint=endpoint).splitlines()[0]
    assert b" 303 " in request(urlencode(safe),auth=False,endpoint=endpoint).splitlines()[0]
    assert b" 400 " in post(**dict(safe,translations="alice"))
    assert b" 400 " in post(revision=1,action="check",vendor="alice",model="wrong",param="folder123")
    # Simulate previously verified profiles. No outbound network in this container.
    sql("""UPDATE ai_text_routes SET config='{"profiles":{"alice":{"model":"aliceai-llm",
        "param":"folder123","models":["aliceai-llm","aliceai-llm-flash"],"ciphertext":[72,17,99]}}}'""")
    page = request(endpoint="/admin/ai")
    assert b'ciphertext' not in page and b'72,17,99' not in page
    assert b" 303 " in post(**dict(safe,editorial="alice"))
    assert sql("SELECT config->>'editorial' FROM ai_text_routes")==b"alice"
    assert b" 409 " in post(**safe)
    assert b" 400 " in post(action="remove",vendor="alice",revision=2)
    assert b" 303 " in post(**dict(safe,revision=2))
    assert b" 303 " in post(action="remove",vendor="alice",revision=3)
    assert sql("SELECT config->'profiles' FROM ai_text_routes")==b"{}"
    assert sql("SELECT count(*) FROM ai_settings")==b"0"
    print("AI routing, origin, revision, safe removal and key isolation OK")


def blog_checks():
    def call(endpoint, data=None, code=303):
        res = request(urlencode(data) if data else None, endpoint=endpoint)
        assert res.split()[1] == str(code).encode(), (endpoint, res[:90])
        return res.split(b"\r\n\r\n", 1)[1]

    def feed():
        return ET.fromstring(call("/news/dzen.xml", code=200)).findall("./channel/item")

    desk = "/admin/blog"
    assert b'id="rules"' in call(desk, code=200)
    assert b'blog-desk.js' in call(desk, code=200)
    # Disposable database only. Exercise a real AVIF through the worker and editor.
    art_id="00000000-0000-4000-8000-000000000057"
    art=desk+"/art/"+art_id
    key=secrets.token_hex(32)
    sql(f"""INSERT INTO blog_art_worker(digest) VALUES(decode('{hashlib.sha256(key.encode()).hexdigest()}','hex'));
        INSERT INTO ai_blog_drafts(id,author_id,topic,source_lang,status,content)
        VALUES('{art_id}','019af100-0000-7000-8000-000000000001','Test','ru','ready',
        '{{"title":"Test storefront","excerpt":"Test","content":"Sample article"}}');""")
    def worker(action,key,lease=None):
        args=["exec",site,"curl","-siS","-H","Host: miropencart.ru","-H","Authorization: Bearer "+key,"-X","POST"]
        if lease:
            args+=["-H","X-Art-Lease: "+lease,"-H","Content-Type: application/octet-stream","--data-binary","@/tmp/cover-test.avif"]
        return docker(*args,"http://127.0.0.1:8080/webhooks/editorial-art/"+action)
    assert b" 401 " in worker("claim","a"*64)[:60]
    assert b" 403 " in request("prompt=storefront",source="https://invalid.example",endpoint=art)[:60]
    assert b'generate-art' in call(desk+"?draft="+art_id,code=200)
    call(art,dict(prompt="storefront"),200)
    call(art,dict(prompt="storefront"),409)
    taken=worker("claim",key)
    assert b" 200 " in taken[:60],taken[:100]
    job,lease,scene=json.loads(taken.split(b"\r\n\r\n",1)[1])[0]
    assert scene=="storefront" and worker("claim",key).endswith(b"[]")
    docker("exec",site,"sh","-ec","magick -size 1280x720 gradient:blue-green /tmp/test.png; avifenc -s 10 /tmp/test.png /tmp/cover-test.avif >/dev/null")
    assert b" 409 " in worker("result/"+job,key,art_id)[:60]
    for _ in range(2):
        result=worker("result/"+job,key,lease)
        assert b" 200 " in result[:60], result[:100]
    location=desk+"/illustrations/"+job
    assert b"ftypavif" in call(location,code=200)
    assert b"ftypavif" not in request(auth=False,endpoint=location)
    assert json.loads(call(art,code=200))["phase"]=="ready"
    uploaded=docker("exec",site,"curl","-siS","-H","Host: miropencart.ru","-H","Origin: "+origin,
        "-b","__Host-miropencart-admin="+token,"-H","Content-Type: application/octet-stream",
        "--data-binary","@/tmp/cover-test.avif","http://127.0.0.1:8080/admin/media/upload")
    assert b" 201 " in uploaded[:60], uploaded[:110]
    selected=json.loads(uploaded.split(b"\r\n\r\n",1)[1])["url"]
    assert selected.endswith(".avif")
    change=dict(draft_id=art_id,slug="private-art",title="Test",excerpt="Private test",
                source_lang="ru",content="Private article",cover=selected)
    call(desk+"/drafts/edit",change)
    assert selected.encode() in call(desk+"?draft="+art_id,code=200)
    call(desk+"/drafts/edit",dict(change,cover="https://invalid.example/cover.avif"),400)
    assert sql(f"SELECT cover_url FROM ai_blog_drafts WHERE id='{art_id}' AND status='ready'")==selected.encode()
    sql(f"DELETE FROM ai_blog_drafts WHERE id='{art_id}';DELETE FROM blog_art_worker")
    print("PASS editorial queue, origin, lease, private preview, retry and worker isolation")
    plan = desk+"/plan"
    assert b" 303 " in request(auth=False,endpoint=plan).splitlines()[0]
    assert b"no-store" in request(endpoint=plan)
    add = dict(action="add",topic="Check cache <button>",due="2027-01-29")
    assert b" 403 " in request(urlencode(add),"https://example.invalid",endpoint=plan).splitlines()[0]
    call(plan,dict(add,due="2027-02-29"),400)
    call(plan,add)
    call(plan,add,400)  # similarity guard rejects a duplicate before INSERT
    rendered = call(plan,code=200)
    assert b"Check cache" in rendered and b"Check cache <button>" not in rendered
    key = sql("SELECT id FROM editorial_plan").decode()
    change = dict(action="move",id=key,revision=1,due="2027-02-02")
    call(plan,change)
    call(plan,change,409)
    call(plan,dict(action="archive",id=key,revision=2))
    assert b"Check cache" not in call(plan,code=200)
    assert b"opencart-cache-checklist" in call(plan,dict(action="check",topic="OpenCart"),200)
    sample=secrets.token_urlsafe(32)
    def signal(subject,code=204):
        reply=docker("exec",site,"curl","-sS","-i","-H","Host: miropencart.ru","-H","Origin: "+origin,
                     "-b","miro_analytics="+sample,"--json",'{"kind":"search","subject":"'+subject+'"}',
                     "http://localhost:8080/api/v1/editorial/signal")
        assert int(reply.split()[1])==code,reply[:90]
    signal("personal-query",400)
    signal("cache")
    assert sql("select count(*) from editorial_daily")==b"0"
    sql(f"INSERT INTO promotion_visitors(token_hash,policy_version,expires_at) VALUES(decode('{hashlib.sha256(sample.encode()).hexdigest()}','hex'),'analytics-1',now()+interval '10 minutes')")
    for _ in range(3):
        signal("cache")
    sql("UPDATE promotion_visitors SET revoked_at=now()")
    signal("cache")
    assert sql("select hits from editorial_daily where subject='cache'")==b"3"
    assert "устаревшей страницы".encode() in call(plan,code=200)
    sql("CREATE EXTENSION IF NOT EXISTS vector")
    sql("INSERT INTO editorial_vectors SELECT id,'demo',md5(body),ARRAY[1,2]::real[] FROM editorial_sources")
    assert sql("select count(*) from editorial_vectors v join editorial_sources s on s.id=v.object_id and md5(s.body)=v.fingerprint where (v.embedding::vector <=> ARRAY[1,2]::real[]::vector)<0.001")==b"4"
    print("Editorial calendar, consent, demand, pgvector and stale updates OK")
    rule = dict(instructions="REVIEW_CONTENT", revision=0)
    assert b" 403 " in request(urlencode(rule), "https://example.invalid", endpoint=desk+"/rules").splitlines()[0]
    call(desk+"/rules", rule)
    call(desk+"/rules", rule, 409)
    call(desk+"/rules", dict(rule,revision=1,instructions=" "),400)
    assert b"REVIEW_CONTENT" in call(desk,code=200)
    assert b"REVIEW_CONTENT" not in call("/blog",code=200)
    assert sql("SELECT count(*) FROM blog_posts WHERE cover_url LIKE '/static/editorial/%.avif'") == b"4"
    assert not feed()
    article = dict(title="A & B", source_lang="ru", slug="draft-check", excerpt="Blog test",
                   cover="/static/editorial/cache.avif", dzen="1",
                   content="## Heading\n\n**Emphasis** [Link](/blog)\n\n" + "Example. " * 44)
    call(desk, dict(article,cover="https://example.invalid/unsafe.avif"), 400)
    call(desk, dict(article,content="short"),400)
    proof=sql("""WITH ev AS (INSERT INTO blog_evidence(owner_id,passage,title,url,published,quote)
        VALUES ('019af100-0000-7000-8000-000000000001','Example.','Private reference','https://www.php.net/hidden-proof','2026-01-01','EDITOR_ONLY_EVIDENCE') RETURNING id) SELECT id FROM ev""").decode()
    call(desk, dict(article,evidence=proof))
    key,rev = sql("SELECT id,(extract(epoch FROM updated_at)*1000000)::bigint FROM blog_posts WHERE slug='draft-check'").decode().split("|")
    admin=call(desk+"?post="+key,code=200)
    assert b"EDITOR_ONLY_EVIDENCE" in admin and b"hidden-proof" in admin
    for public in (call("/news/dzen.xml",code=200),call("/blog/draft-check",code=200)):
        assert b"EDITOR_ONLY_EVIDENCE" not in public and b"hidden-proof" not in public
    assert b" 303 " in request(auth=False,endpoint=desk+"?post="+key).splitlines()[0]
    print("Private evidence stays outside public HTML and Dzen RSS")
    item, = feed()
    assert item.findtext("link")==origin+"/blog/draft-check"
    assert item.findtext("guid")=="urn:uuid:"+key
    assert item.findall("category")[0].text=="native-draft"
    assert "format-article" in [c.text for c in item.findall("category")]
    enclosure=item.find("enclosure").attrib
    assert enclosure["type"]=="image/avif" and enclosure["url"]==origin+article["cover"]
    assert int(enclosure["length"])==len(call(article["cover"],code=200))
    body=item.findtext("{http://purl.org/rss/1.0/modules/content/}encoded")
    assert body.count(enclosure["url"])==1 and "<b>Emphasis</b>" in body and origin+"/blog" in body
    assert b'<option value="publish" selected' in call(desk+"?new=1",code=200)
    assert b'<option value="1" selected' in admin
    call(desk+"/posts/"+key,dict(article,revision=rev,dzen="invalid"),400)
    call(desk+"/posts/"+key,dict(article,revision=rev,dzen="publish"))
    direct, = feed()
    assert direct.findtext("guid")==item.findtext("guid")
    assert direct.findtext("category")=="native-yes" and "native-draft" not in ET.tostring(direct,encoding="unicode")
    assert b'<option value="publish" selected' in call(desk+"?post="+key,code=200)
    rev=sql("SELECT (extract(epoch FROM updated_at)*1000000)::bigint FROM blog_posts WHERE slug='draft-check'").decode()
    article.pop("dzen")
    call(desk+"/posts/"+key,dict(article,revision=rev))
    call(desk+"/posts/"+key,dict(article,revision=rev),409)
    assert not feed()
    assert sql("SELECT count(*) FROM autopublish_outbox") == b"0"
    print("Blog, rules, revisions, AVIF metadata and draft, direct and disabled RSS OK")


def channel_checks():
    def call(endpoint, data=None, code=303):
        res = request(urlencode(data) if data else None, endpoint=endpoint)
        assert res.split()[1] == str(code).encode(), (endpoint, res[:90])
        return res.split(b"\r\n\r\n", 1)[1]

    def wait_for(q, value):
        for _ in range(24):
            if sql(q) == value:
                return
            time.sleep(.5)
        raise AssertionError((q, sql(q), sql("SELECT status,last_error,payload_json->>'target' FROM autopublish_outbox")))

    def feed():
        return ET.fromstring(call("/news/dzen.xml", code=200)).findall("./channel/item")

    base = "/admin/autopublish"
    sql("UPDATE autopublish_settings SET enabled=true,quiet_hours_enabled=false,min_interval_minutes=0")
    channels = {}
    for provider, target in [("vk", "4567"), ("max", "-1234")]:
        channel = dict(provider=provider, target_ref=target, label=provider, token="fixture-only",
                       template_body="{{title}} {{url}}", utm_source=provider,
                       button_label="Read", enabled=1)
        if provider == "vk":
            call(base + "/channels", dict(channel, target_ref="-42"), 400)
        call(base + "/channels", channel)
        channels[provider] = sql(f"SELECT id FROM autopublish_channels WHERE provider='{provider}'").decode()
    assert b"fixture-only" not in call(base, code=200)
    article = dict(id="", title="A & B", content="**Test** article", excerpt="Example < & >",
                   slug="distribution-test", action="publish", publish_dzen_rss=1, publish_vk=1, publish_max=1)
    assert not feed()
    call("/admin/news", article)
    article["id"] = sql("SELECT id FROM site_news WHERE slug='distribution-test'").decode()
    assert sql("SELECT count(*) FROM autopublish_outbox") == b"0"
    entries = feed()
    assert len(entries) == 1 and entries[0].findtext("title") == "A & B"
    assert entries[0].findtext("guid").endswith("/news/distribution-test")
    # Verify both RSS references, including when a writer supplied their own inline image.
    uploaded=docker("exec",site,"curl","-siS","-H","Host: miropencart.ru","-H","Origin: "+origin,
        "-b","__Host-miropencart-admin="+token,"-H","Content-Type: application/octet-stream",
        "--data-binary","@/app/static/editorial/parcel.avif","http://127.0.0.1:8080/admin/media/upload")
    assert b" 201 " in uploaded[:60], uploaded[:110]
    cover=json.loads(uploaded.split(b"\r\n\r\n",1)[1])["url"]
    assert cover.endswith(".avif")
    for mode, marker, inline in [("draft", "native-draft", False), ("publish", "native-yes", True)]:
        content = article["content"] + ("\n\n![Illustration](" + cover + ")" if inline else "")
        call("/admin/news", dict(article, cover_url=cover, dzen_mode=mode, content=content))
        item, = feed()
        assert item.findtext("category") == marker
        media = item.find("enclosure").attrib
        assert media["url"] == origin + cover and media["type"] == "image/avif"
        body = item.findtext("{http://purl.org/rss/1.0/modules/content/}encoded")
        assert body.count(media["url"]) == 1 and "<b>Test</b>" in body
    call("/admin/news", dict(article, dzen_mode="off"))
    assert not feed()
    call("/admin/news", dict(article, dzen_mode="invalid"), 400)
    assert sql("SELECT count(*) FROM autopublish_outbox") == b"0"
    for cid in channels.values():
        call(base + "/routes", dict(source_kind="news", category_slug="", channel_id=cid,
                                    priority=10, delay_minutes=30, auto_publish=1))
    call("/admin/news", article)
    assert sql("SELECT count(*) FROM autopublish_outbox WHERE status='queued'") == b"2"
    assert sql("SELECT count(*) FROM autopublish_outbox WHERE rendered_text LIKE '%utm_source=%'") == b"2"
    article["title"] = "Second version"
    call("/admin/news", article)
    assert sql("SELECT count(*) FROM autopublish_outbox") == b"2"
    assert sql("SELECT count(*) FROM autopublish_outbox WHERE rendered_text LIKE 'Second version%'") == b"2"
    assert feed()[0].findtext("title") == "Second version"
    # Fail an insert inside a business transaction. No article should survive.
    sql("ALTER TABLE autopublish_outbox ADD CHECK (payload_json->>'title' <> 'forced failure')")
    call("/admin/news", dict(article, id="", slug="must-rollback", title="forced failure"), 500)
    assert sql("SELECT count(*) FROM site_news WHERE slug='must-rollback'") == b"0"
    sql("UPDATE autopublish_settings SET enabled=false; UPDATE autopublish_outbox SET next_run_at=now()")
    time.sleep(6)
    assert sql("SELECT sum(attempts) FROM autopublish_outbox") == b"0"
    vk = channels["vk"]
    sql(f"""UPDATE autopublish_channels SET target_ref='9876' WHERE id='{vk}';
        UPDATE autopublish_outbox SET status='sending',updated_at=now()-interval '5 minutes'
        WHERE channel_id<>'{vk}'; UPDATE autopublish_settings SET enabled=true""")
    wait_for("SELECT string_agg(status,',' ORDER BY status) FROM autopublish_outbox", b"skipped,unknown")
    item = sql("SELECT id FROM autopublish_outbox WHERE status='unknown'").decode()
    endpoint = base + "/outbox/" + item
    assert b"/reconcile" in call(base, code=200)
    call(endpoint + "/retry", {"submit":1}, 404)
    call(endpoint + "/reconcile", dict(decision="found", remote_id=""), 400)
    call(endpoint + "/reconcile", dict(decision="found", remote_id="mid.fixture"))
    call(endpoint + "/reconcile", dict(decision="found", remote_id="mid.fixture"), 400)
    assert sql("SELECT sum(sent_count) FROM autopublish_channels") == b"1"
    call(base + "/channels/" + vk + "/delete", {"submit":1}, 400)
    call("/admin/news", dict(article, action="unpublish"))
    assert not feed()
    # Exercise the positive eligibility branch without a provider call.
    sql(f"UPDATE autopublish_channels SET target_ref='4567' WHERE id='{vk}'")
    call("/admin/news", dict(article, id="", slug="offline-check"))
    sql(f"UPDATE autopublish_channels SET token_ciphertext=NULL WHERE id='{vk}'")
    sql(f"""UPDATE autopublish_outbox SET next_run_at=now()
          WHERE channel_id='{vk}' AND status='queued'""")
    wait_for(f"SELECT count(*) FROM autopublish_outbox WHERE channel_id='{vk}' AND status='failed'", b"1")
    assert sql("SELECT count(*) FROM autopublish_outbox WHERE status='queued'") == b"1"
    new_id = sql("SELECT id FROM site_news WHERE slug='offline-check'").decode()
    call("/admin/news", dict(article, id=new_id, slug="offline-check", action="unpublish"))
    assert sql("SELECT count(*) FROM autopublish_outbox WHERE status='queued'") == b"0"
    assert sql("SELECT count(*) FROM mspos_jobs") == b"0"
    print("Queue, VK, MAX, Dzen, rollback and reconciliation OK")


def public_checkout_checks():
    from uuid import uuid4
    oid=str(uuid4())
    buyer=str(uuid4())
    module=sql("SELECT id FROM modules WHERE slug='tbank-acquiring'").decode()
    assert module, "missing catalog seed"
    docker("exec","-u","0",site,"sh","-ec","mkdir -p /app/releases; printf sample >/app/releases/demo.zip")
    checksum=hashlib.sha256(b"sample").hexdigest()
    sql(f"""UPDATE mspos_control SET mode='mspos',catalog=true,terminal='isolated',alive_until=now()+interval '60 seconds';
        UPDATE acquiring_routes SET cards=true WHERE provider='cloudpayments';
        INSERT INTO users(id,username,display_name,ref_code,email,email_verified_at)
        VALUES('{buyer}','catalog_user','Покупатель','catalog-fixture','catalog@example.invalid',now());
        INSERT INTO customer_sessions VALUES(decode('{digest}','hex'),'{buyer}',now()+interval '10 minutes',now()+interval '1 day');
        UPDATE modules SET checkout_ready=true,current_version='71.0.0',price_kopecks=90000,status='published',activation_sku='tbank_acquiring' WHERE id='{module}';
        INSERT INTO module_releases(module_id,version,storage_key,file_size_bytes,sha256_hex,security_scan_status) VALUES('{module}','71.0.0','demo.zip',6,'{checksum}','clean');
        INSERT INTO orders (id,buyer_id,total_kopecks,provider,status,fiscal_receipt_status)
        VALUES('{oid}','{buyer}',1000,'cloudpayments','pending','pending_payment');
        INSERT INTO cloudpayments_orders(order_id,smoke,is_test,email,terminal_public_id,fiscal_source)
        VALUES('{oid}',false,false,'catalog@example.invalid','isolated','mspos');
        INSERT INTO mspos_jobs(order_id,operation,kind,amount,body,claimed_at,terminal,proof,ofd_at)
        SELECT '{oid}',op,kind,1000,'{{}}',now(),'isolated','{{}}',now() FROM (VALUES ('sale','Income'),('cloud:100','IncomeReturn')) AS x(op,kind);""")
    category=sys.argv[2][2:]
    npd=category=="shared_npd"
    agent=category in ("ip","ooo") or npd
    legal="self_employed_npd" if npd else category
    tax="npd" if npd else "usn_no_vat"
    if agent:
        seller=str(uuid4())
        inn="7707083893" if category=="ooo" else "500100732259"
        sql(f"""INSERT INTO users(id,username,display_name,ref_code,is_seller,seller_status,seller_phone)
           VALUES('{seller}','fixture_payee','Получатель','fixture-payee',true,'approved','+70000000000');
           INSERT INTO seller_profiles(user_id,public_brand_name,tax_regime,legal_type,legal_name,inn,verified_at,selling_state,payout_state)
           VALUES('{seller}','Тест','{tax}','{legal}','Тест','{inn}',now(),'active','ready');
           INSERT INTO marketplace_seller_fiscal(seller_id,is_agent_sale) VALUES('{seller}',true);
           INSERT INTO legal_documents(doc_type,version,title,body_md,is_active,effective_from) VALUES('seller_agency_offer','fixture','Документ','Текст',true,now()-interval '1 day');
           INSERT INTO seller_agreements(id,agreement_number,user_id,kind,legal_doc_id,doc_version,doc_sha256,legal_type,inn,profile_snapshot,sign_method)
           SELECT '{uuid4()}','fixture','{seller}','joining_statement',id,'1',repeat('0',64),'{legal}','{inn}','{{}}','paper_manual'
           FROM legal_documents WHERE doc_type='seller_agency_offer' AND is_active AND effective_from<=now() LIMIT 1;
           UPDATE modules SET seller_id='{seller}' WHERE id='{module}';""")
        assert sql("SELECT count(*) FROM seller_agreements WHERE agreement_number='fixture'")==b"1"
        assert b" 400 " in request(f"revision=2&scope=public&{category}=on",endpoint="/admin/payments/sales").splitlines()[0]
        sql(f"""UPDATE mspos_control SET agent_sdk=true;
            UPDATE payout_policy SET preferred_bank='tbank';
            INSERT INTO settlement_profiles(owner_id,base,market,support,exchange,accounts,proposal,proposal_scope)
            VALUES('{buyer}','tbank','inherit','inherit','inherit',
                jsonb_build_object('tbank',jsonb_build_object('bik','044525974','account','40702810000000000001'),
                      'sber',jsonb_build_object('bik','044525225','account','40702810000000000002')),'none','all');
            INSERT INTO cp_destinations(revision,bank,digest,actor)
              VALUES(1,'sber',encode(sha256(convert_to('bank-account-v1/044525225/40702810000000000002','UTF8')),'hex'),'{buyer}');""")
        if npd:
            sql(f"""UPDATE seller_profiles SET npd_own_work_confirmed_at=now() WHERE user_id='{seller}';
                UPDATE payout_npd_requests SET state='active' WHERE seller_id='{seller}';
                INSERT INTO taxpayer_checks(inn,check_kind,check_date,status,raw_payload)
                  VALUES('{inn}','fns_npd',(now() AT TIME ZONE 'Europe/Moscow')::date,'npd_active','{{}}');
                INSERT INTO payout_npd_evidence(seller_id,inn,business_day,outside_income,evidence_ref,owner_id)
                  VALUES('{seller}','{inn}',(now() AT TIME ZONE 'Europe/Moscow')::date,0,'Fixture NPD','019af100-0000-7000-8000-000000000001');""")
            assert sql(f"SELECT commerce_allowed('{seller}',90000)")==b't'
    selector=category if agent else "own"
    result=request(f"revision=2&scope=public&{selector}=on",endpoint="/admin/payments/sales")
    assert b" 303 " in result.splitlines()[0],result[:210]
    args=["exec",site,"curl","-siS","-H","Host: miropencart.ru","-H","Origin: "+origin,"-b","__Host-miropencart-customer="+token]
    url="http://127.0.0.1:8080/checkout/tbank-acquiring"
    page=docker(*args,url)
    assert b" 200 " in page.splitlines()[0],page[:300]
    price=int(re.search(rb'name="displayed_kopecks" value="([0-9]+)"',page)[1])
    rid=re.search(rb'name="request_id" value="([^"]+)"',page)[1].decode()
    def buy(price):
        return docker(*args,"-d",urlencode(dict(request_id=rid,quantity=1,domains="shop.example",payment_method="card",displayed_kopecks=price)),url)
    assert b" 303 " not in buy(1).splitlines()[0]
    resp=buy(price)
    assert b" 303 " in resp.splitlines()[0],resp[:390]
    assert sql(f"SELECT count(*) FROM cloudpayments_orders p JOIN orders o ON o.id=p.order_id WHERE p.order_id='{rid}' AND p.fiscal_source='mspos' AND NOT p.smoke AND NOT p.is_test AND o.total_kopecks={price}")==b"1"
    import hmac
    def notify(event,expected=0):
        details=dict(InvoiceId=rid,AccountId=buyer,TransactionId="81355",Currency="RUB",Amount=f"{price//100}.{price%100:02d}",TestMode="0",Status="Completed",DateTime=time.strftime("%Y-%m-%d %H:%M:%S",time.gmtime()),OperationType="Payment")
        if event=="refund":
            details.update(TransactionId="81356",PaymentTransactionId="81355",OperationType="Refund")
        body=urlencode(details)
        mac=base64.b64encode(hmac.digest(b"isolated",body.encode(),"sha256")).decode()
        data=docker("exec",site,"curl","-sS","-H","Host: miropencart.ru","-H","Content-HMAC: "+mac,
            "-d",body,"http://127.0.0.1:8080/webhooks/cloudpayments/"+event)
        assert json.loads(data)["code"]==expected,(event,data[:100])
    if agent:
        assert sql(f"SELECT c.bank||':'||r.preferred_bank FROM cp_order_sources c JOIN payout_order_routes r ON r.order_id=c.sale WHERE c.sale='{rid}'")==b'sber:tbank'
    if npd:
        assert sql(f"SELECT count(*) FROM npd_orders WHERE order_id='{rid}' AND pilot_id IS NULL AND kind='b2c_individual'")==b'1'
        assert sql(f"SELECT commerce_allowed('{seller}',npd_tax_limit())")==b'f'
        sql(f"UPDATE seller_profiles SET selling_state='suspended_admin' WHERE user_id='{seller}'")
        notify("check",13)
        sql(f"UPDATE seller_profiles SET selling_state='active' WHERE user_id='{seller}'")
    notify("check")
    notify("pay")
    notify("pay")
    def events():
        return sql(f"SELECT string_agg(a.kind,',' ORDER BY a.kind) FROM marketplace_activation_events a JOIN order_items i ON i.id=a.item_id WHERE i.order_id='{rid}' AND a.domain='shop.example'")
    assert events()==b"grant"
    assert b" 303 " in request("revision=3&scope=off",endpoint="/admin/payments/sales").splitlines()[0]
    assert b" 200 " not in docker(*args,url).splitlines()[0]
    notify("refund")
    notify("refund")
    assert events()==b"grant,revoke"
    assert sql(f"SELECT count(*) FROM mspos_jobs WHERE order_id='{rid}'")==b"2"
    if agent:
        assert sql(f"""SELECT count(*) FROM mspos_jobs WHERE order_id='{rid}' AND body#>>'{{Items,0,AgentSign}}'='64'
          AND body#>>'{{Items,0,PurveyorData,Inn}}'='{inn}'""")==b"2"
        assert sql(f"""SELECT count(*) FROM order_items WHERE order_id='{rid}' AND sale_legal_model='agent'
          AND seller_net_kopecks+platform_fee_kopecks=line_total_kopecks AND seller_agreement_id IS NOT NULL""")==b"1"
        if npd:
            assert sql(f"SELECT count(*) FROM npd_receipt_jobs WHERE order_id='{rid}'")==b'0'
            assert sql(f"SELECT count(*) FROM npd_tax_events WHERE order_id='{rid}' AND rate=4 AND period IS NOT NULL AND status='review'")==b'2'
            sql(f"UPDATE mspos_jobs SET claimed_at=now(),terminal='isolated',proof='{{}}',ofd_at=now() WHERE order_id='{rid}'")
            assert sql(f"SELECT count(*) FROM npd_tax_events WHERE order_id='{rid}' AND status='fns_check'")==b'2'
            assert sql(f"SELECT sum(amount) FROM npd_tax_events WHERE order_id='{rid}'")==b'0'
        print("PASS agent", category)
    print("PASS catalog, MSPOS-K, real scope isolated order, stale price and stop")


if not __debug__ or len(sys.argv) not in (2,3) or len(sys.argv)==3 and sys.argv[2] not in ("--catalog","--ip","--ooo","--shared_npd"):
    sys.exit("Run python3 scripts/distribution-test.py LOCAL_APP_IMAGE [--catalog|--ip|--ooo|--shared_npd]")
try:
    db = start("--network=none", "-e", "POSTGRES_HOST_AUTH_METHOD=trust",
               "pgvector/pgvector:0.8.7-pg19-bookworm")
    ready(db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres")
    account=next("40702810"+str(i)+"00000000001" for i in range(10)
                 if sum(int(d)*[7,1,3][j%3] for j,d in enumerate("65340702810"+str(i)+"00000000001"))%10==0)
    second=next("40702810"+str(i)+"00000000002" for i in range(10)
                 if sum(int(d)*[7,1,3][j%3] for j,d in enumerate("65340702810"+str(i)+"00000000002"))%10==0)
    pin=hashlib.sha256(("bank-account-v1/044030653/"+account).encode()).hexdigest()
    site = start("--network=container:" + db, "-e", "RELEASE_DIR=/app/releases",
                 "-e", "MEDIA_DIR=/tmp/public", "-e", "PRIMARY_ORIGIN=" + origin,
                 "-e", "PAYOUT_TBANK_STATEMENT_ACCOUNTS=044030653:"+second,
                 "-e", "PAYOUT_SBER_STATEMENT_ACCOUNTS=044030653:"+account,
                 "-e", "CLOUDPAYMENTS_SBER_ACCOUNT_DIGEST="+pin,
                 "-e", "CLOUDPAYMENTS_PUBLIC_ID=isolated", "-e", "CLOUDPAYMENTS_API_SECRET=isolated",
                 *(["-e","STRIZH_MARKETPLACE_URL=https://example.invalid/fixture",
                    "-e","STRIZH_MARKETPLACE_KEY="+secrets.token_hex(32),
                    "-e","STRIZH_MARKETPLACE_CATALOG=1","-e","PAYOUT_AGENT_RECONCILIATION=1","-e","MSPOS_AGENT_ACCEPTED=1"] if len(sys.argv)==3 else []),
                 "-e", "CLOUDPAYMENTS_MODE=live", "-e", "CLOUDPAYMENTS_FISCAL_MODE=cloud_checks",
                 "-e", "CLOUDPAYMENTS_SMOKE_EMAIL=buyer@example.invalid",
                 "-e", "CLOUDPAYMENTS_LIVE_SCOPE=smoke", "-e", "CLOUDPAYMENTS_SMOKE_MODULE=store-contact-schema",
                 "-e", "CLOUDKASSIR_API_SECRET=isolated", "-e", "CLOUDKASSIR_TERMINAL=isolated",
                 "-e", "MSPOS_ONLY_TERMINAL=isolated", "-e", "MSPOS_DEVICE_SECRET" + "=" + "1"*64,
                 "-e", "MSPOS_ACCEPTANCE=ofd_verified_no_provider_receipts", "-e", "MSPOS_MAIL=ofd",
                 "-e", "AI_SETTINGS_KEY="+secrets.token_urlsafe(32),
                 "-e", "AUTH_SETTINGS_KEY="+secrets.token_urlsafe(32),
                 "-e", "DATABASE_URL=postgres://postgres@127.0.0.1/postgres", sys.argv[1])
    ready(site, "curl", "-fs", "http://localhost:8080/readyz")
    assert b" 303 " in request(auth=False).splitlines()[0]
    sql(f"""INSERT INTO admin_sessions(token_hash,user_id,expires_at,passkey_at,password_at)
         VALUES(decode('{digest}','hex'),'019af100-0000-7000-8000-000000000001',
         now()+interval '3 minutes',now(),now())""")
    if len(sys.argv)==3:
        fiscal_checks()
        public_checkout_checks()
        sys.exit(0)
    sql("UPDATE author_notify_channels SET bot_username='fixture_bot',token_cipher=decode('aa','hex'),verified_at=now() WHERE provider='max'")
    shot="/admin/settings/screenshots"
    params="quality=72&speed=7&max_side=1600"
    assert b'inputmode="numeric" name="max_side" min="640" max="3072" required value="1920"' in request(endpoint="/admin/settings")
    assert b" 303 " in request(params,auth=False,endpoint=shot).splitlines()[0]
    assert b" 403 " in request(params,"https://example.invalid",endpoint=shot).splitlines()[0]
    assert b" 303 " in request(params,endpoint=shot).splitlines()[0]
    for bad in ["quality=29&speed=7&max_side=1600","quality=72&speed=11&max_side=1600","quality=72&speed=7&max_side=3073"]:
        assert b" 400 " in request(bad,endpoint=shot).splitlines()[0]
    config=request(endpoint="/admin/settings").split(b'id="screenshots"',1)[1]
    for field,value in [(b"max_side",b"1600"),(b"quality",b"72"),(b"speed",b"7")]:
        assert b'value="'+value+b'"' in config.split(b'name="'+field+b'"',1)[1].split(b'>',1)[0]
    print('PASS AVIF settings, auth, origin, persistence and bounds')
    admin_page=request(endpoint="/admin/notifications")
    personal=request(endpoint="/seller/notifications")
    assert b'staff-content' in admin_page and b'name="bot_username"' not in admin_page,admin_page[:100]
    assert b'staff-content' in request(endpoint="/admin/forum")
    assert b'/link/telegram' not in personal and b'/link/max' in personal,personal[:100]
    assert b'referrer-policy: same-origin' in personal.lower()
    link="/seller/notifications/link/max"
    for src in ["null","https://example.invalid"]:
        assert b" 403 " in request("link=1",src,endpoint=link).splitlines()[0]
    for _ in range(2):
        linked=request("link=1",endpoint=link)
        assert b'https://max.ru/fixture_bot?start=' in linked and b'no-store' in linked,linked[:110]
    assert sql("SELECT count(*) FROM author_notify_link_codes")==b'1'
    assert b' 303 ' in request("unlink=1",endpoint="/seller/notifications/unlink/max").splitlines()[0]
    assert sql("SELECT count(*) FROM author_notify_link_codes")==b'0'
    # Committed webhook wakes the waiting tab. No external API or real token.
    secret=secrets.token_urlsafe(32)
    hook_digest=hashlib.sha256(secret.encode()).hexdigest()
    sql(f"UPDATE author_notify_channels SET webhook_hash='{hook_digest}' WHERE provider='max'")
    waiting=request("link=1",endpoint=link)
    code=re.search(rb'fixture_bot[?]start=([a-zA-Z0-9_-]+)',waiting)[1].decode()
    attempt=re.search(rb'data-attempt="([0-9a-f-]{36})"',waiting)[1].decode()
    watch="/seller/notifications/status/"+attempt
    assert code not in watch and b'notification-link.js' in waiting
    assert b" 200 " not in request(auth=False,endpoint=watch).splitlines()[0]
    with ThreadPoolExecutor(1) as pool:
        future=pool.submit(request,endpoint=watch)
        time.sleep(0.5)
        assert not future.done()
        payload=json.dumps(dict(update_type="bot_started",chat_id=40005,user=dict(user_id=40005,name="Fixture"),payload=code))
        answer=docker("exec",site,"curl","-siS","-H","Host: miropencart.ru","-H","Content-Type: application/json",
            "-H","X-Max-Bot-Api-Secret: "+secret,"-d",payload,"http://127.0.0.1:8080/webhooks/author-notify/max")
        assert b" 200 " in answer.splitlines()[0]
        updated=future.result(timeout=6)
    for result in [updated,request(endpoint=watch)]:
        assert b' 200 ' in result.splitlines()[0] and b'private, no-store' in result.lower()
        assert b'data-channel-option="max"' in result and b'/unlink/max' in result and code.encode() not in result
    assert b' 303 ' in request("notify_sales=1",endpoint="/seller/notifications/prefs").splitlines()[0]
    assert sql("SELECT max_enabled FROM author_notification_prefs WHERE max_chat_id=40005")==b't'
    assert b' 303 ' in request("unlink=1",endpoint="/seller/notifications/unlink/max").splitlines()[0]
    assert b' 410 ' in request(endpoint=watch).splitlines()[0]
    print("PASS MAX webhook wake-up, stale tab, session, missed event and unlink")
    sql("UPDATE author_notify_channels SET token_cipher=null,verified_at=null WHERE provider='max'")
    assert b' 303 ' in request("site=demo.invalid&own=yes",endpoint="/admin/treasury/project").splitlines()[0]
    assert sql("SELECT cp_owned_on('DEMO.invalid',since),cp_owned_on('demo.invalid',since-1),cp_owned_on('miropencart.ru',since) FROM cp_owned_projects")==b't|f|f'
    assert b' 400 ' in request("site=miropencart.ru&own=yes",endpoint="/admin/treasury/project").splitlines()[0]
    fiscal_checks()
    admin_stream_checks()
    newsroom_checks()
    provider_checks()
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
    blog_checks()
    channel_checks()
    treasury=request(endpoint="/admin/treasury")
    assert "Сбер · •••• 0001".encode() in treasury and account.encode() not in treasury, treasury[:120]
    order_checks()
finally:
    for container in reversed(containers):
        subprocess.run(["docker", "rm", "-fv", container], check=True, stdout=subprocess.DEVNULL)
