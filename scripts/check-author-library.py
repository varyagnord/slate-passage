"""Exercise author statistics, buyer entitlements, archive matching and recovery search.
Build miropencart:author-library first. Requires Docker, requests and BeautifulSoup.
All writes target a fresh test database on a disposable Docker network.
"""

import base64
import hashlib
import os
import secrets
import subprocess
import time

import requests
from bs4 import BeautifulSoup

name = "miro-audit-" + secrets.token_hex(4)


def run(*a, stdin=None):
    return subprocess.check_output(a, input=stdin, text=True).strip()


def docker(*a):
    return run("docker", *a)


db = name + "-db"
app = name + "-app"


def sql(q):
    return run(
        "docker",
        "exec",
        "-i",
        db,
        "psql",
        "-XqAt",
        "-v",
        "ON_ERROR_STOP=1",
        "-U",
        "postgres",
        "-d",
        "market",
        stdin=q,
    )


def wait(fn):
    for _ in range(90):
        try:
            if v := fn():
                return v
        except (requests.RequestException, subprocess.CalledProcessError):
            pass
        time.sleep(1)
    raise AssertionError(fn.__code__.co_firstlineno)


def ck(x, msg):
    assert x, msg
    print("PASS", msg, flush=True)


try:
    docker(
        "network",
        "create",
        "--subnet",
        os.getenv("ACTIVITY_QA_SUBNET", "192.0.2.160/28"),
        name,
    )
    docker(
        "run",
        "-d",
        "--network",
        name,
        "--network-alias",
        "db",
        "--name",
        db,
        "-e",
        "POSTGRES_DB=market",
        "-e",
        "POSTGRES_PASSWORD=test",
        "pgvector/pgvector:0.8.7-pg19-bookworm",
    )
    wait(lambda: sql("select 1") == "1")
    docker(
        "run",
        "-d",
        "--network",
        name,
        "--name",
        app,
        "-p",
        "127.0.0.1::8080",
        "-e",
        "PRIMARY_ORIGIN=http://localhost",
        "-e",
        "DOCS_ORIGIN=http://docs.localhost",
        "-e",
        "DATABASE_URL=postgres://postgres:test@db/market",
        "-e",
        "RELEASE_DIR=/app/releases",
        "-e",
        "MONITOR_DIR=/app/monitor",
        os.getenv("ACTIVITY_QA_IMAGE", "miropencart:author-library"),
    )
    base = "http://" + docker("port", app, "8080")
    wait(lambda: requests.get(base + "/readyz").ok)
    uid = sql(
        "insert into users(username,ref_code,email,display_name,role_code,is_seller,seller_status) values('activityqa','qaact','qa@example.invalid','Example','seller',true,'approved') returning id"
    )
    raw = os.urandom(32)
    sql(
        f"insert into customer_sessions values(decode('{hashlib.sha256(raw).hexdigest()}','hex'),'{uid}',now()+interval '10 minutes',now()+interval '20 minutes')"
    )
    s = requests.Session()
    s.cookies.set(
        "miropencart-customer", base64.urlsafe_b64encode(raw).decode().rstrip("=")
    )

    def module(slug, free, php):
        return sql(
            f"insert into modules(seller_id,category_id,slug,title,short_summary,status,is_free,price_kopecks,compatible_builds,compatible_php) select '{uid}',id,'{slug}','{slug}','Оплата на витрине с выдачей чека','published',{str(free).lower()},10000,ARRAY['OpenCart 3'],ARRAY['{php}'] from categories limit 1 returning id"
        )

    src = module("qa-old", False, "8.2")
    dst = module("qa-new", True, "8.2")
    bad = module("qa-other", False, "5.6")
    for m in [src, dst, bad]:
        sql(f"insert into module_match_profiles values('{m}','pay','{m[:4]}')")
    content = "test release"
    docker("exec", app, "sh", "-c", "printf 'test release' >/app/releases/qa.zip")

    def release(m):
        return sql(
            f"insert into module_releases(module_id,version,storage_key,file_size_bytes,sha256_hex) values('{m}','1.0','qa.zip',{len(content)},'{hashlib.sha256(content.encode()).hexdigest()}') returning id"
        )

    file = release(dst)
    paidfile = release(src)
    url = base + "/module/qa-new/download/" + file
    ck(
        requests.head(url).status_code == 200
        and sql("select count(*) from module_file_issues") == "0",
        "HEAD does not count",
    )
    ck(
        requests.get(url).text == content
        and s.get(url).text == content
        and s.get(url).text == content,
        "guest and repeated signed-in ZIP",
    )
    ck(
        sql("select count(*) from buyer_free_modules") == "1"
        and sql("select sum(total) from module_issue_days") == "3",
        "atomic counts and one library record",
    )
    r = s.get(base + "/account")
    ck(
        r.ok and "qa-new" in r.text and file in r.text,
        "buyer library and direct download",
    )
    ck(
        requests.get(base + "/module/qa-old/download/" + paidfile).status_code == 404,
        "paid ZIP denied before payment",
    )
    order = sql(
        f"insert into orders(buyer_id,provider,status,total_kopecks,paid_at) values('{uid}','cloudpayments','paid',30000,now()) returning id"
    )
    sql(
        f"insert into cloudpayments_orders(order_id,is_test,email) values('{order}',false,'qa@example.invalid')"
    )
    item = sql(
        f"insert into order_items(order_id,module_id,seller_id,qty,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks) values('{order}','{src}','{uid}',3,10000,30000,4500,25500) returning id"
    )
    sql(
        f"insert into ledger_entries(user_id,order_id,entry_type,amount_kopecks,idempotency_key) values('{uid}','{order}','seller_pending_credit',25500,'{item}:seller_pending_credit')"
    )
    sql(
        f"insert into cloudpayments_refunds values('qa1','{order}',1000);insert into ledger_entries(user_id,order_id,entry_type,amount_kopecks,idempotency_key) values('{uid}','{order}','refund_debit',-850,'cloud-refund:qa1:seller')"
    )
    ck(
        sql(
            f"select sum(qty)||','||sum(gross)||','||sum(refund)||','||sum(credit) from seller_trade_operations where module_id='{src}'"
        )
        == "3,30000,1000,24650",
        "three licences, one sale, partial refund, actual credit",
    )
    report = s.get(base + f"/seller/modules/{src}/statistics")
    ck(
        report.ok and order in report.text and "246" in report.text,
        "author detail, dated operations",
    )
    fragment = s.get(
        base + "/seller/modules?days=7",
        headers={"HX-Target": "author-report", "HX-Request": "true"},
    )
    ck(
        fragment.ok
        and "author-report" in fragment.text
        and "<html" not in fragment.text,
        "HTMX report",
    )
    foreign = sql(f"select id from modules where seller_id<>'{uid}' limit 1")
    ck(
        s.get(base + f"/seller/modules/{foreign}/statistics").status_code == 404,
        "another author's report inaccessible",
    )
    sql(f"update modules set status='archived' where id='{src}'")
    wait(
        lambda: (
            sql(
                f"select count(*) from archive_comparisons where source_id='{src}' and verified"
            )
            == "1"
        )
    )
    ck(
        sql(f"select count(*) from archive_refresh_state where source_id='{src}'")
        == "1",
        "comparison inputs cached",
    )
    old_signature = sql(
        f"select signature from archive_refresh_state where source_id='{src}'"
    )
    sql("select queue_archive_refresh()")
    wait(
        lambda: (
            sql(
                "select count(*) from background_jobs where job_type='archive_comparisons' and status in('queued','running')"
            )
            == "0"
        )
    )
    ck(
        sql(f"select signature from archive_refresh_state where source_id='{src}'")
        == old_signature,
        "unchanged comparison survives retry",
    )
    r = s.get(base + "/module/qa-old")
    ck(
        r.ok
        and "qa-new" in r.text
        and "qa-other"
        not in BeautifulSoup(r.text, "html.parser").select_one("article").text
        and order in r.text,
        "qualified archive alternative and buyer order",
    )
    ck(
        s.get(base + "/module/qa-old/download/" + paidfile).text == content,
        "archived paid ZIP for owner",
    )
    ck(
        s.get(base + "/module/qa-old/download/" + paidfile, allow_redirects=False).ok
        and requests.get(base + "/module/qa-old/download/" + paidfile).status_code
        == 404,
        "private archive access isolated",
    )
    response = s.get(base + "/en/seller/modules?days=7")
    ck(response.ok and "Paid orders" in response.text, "localized author report")
    sql(f"update module_match_profiles set task='unrelated' where module_id='{dst}'")
    ck(
        "qa-new"
        not in BeautifulSoup(s.get(base + "/module/qa-old").text, "html.parser")
        .select_one("article")
        .text,
        "old comparison hidden immediately after changes",
    )
    sql(f"update module_match_profiles set task='pay' where module_id='{dst}'")
    wait(
        lambda: (
            sql(
                f"select count(*) from archive_comparisons a join archive_fact_revisions r on r.module_id=a.target_id and r.revision=a.dst_revision where a.source_id='{src}' and a.target_id='{dst}' and a.verified"
            )
            == "1"
        )
    )
    sql(f"insert into module_alternatives values('{src}','{dst}','exclude','');")
    ck(
        "qa-new"
        not in BeautifulSoup(s.get(base + "/module/qa-old").text, "html.parser")
        .select_one("article")
        .text,
        "manual exclusion",
    )
    sql(
        f"delete from module_alternatives where source_id='{src}';update archive_matching_config set enabled=false;update orders set status='refunded' where id='{order}'"
    )
    ck(
        s.get(base + "/module/qa-old/download/" + paidfile).status_code == 404,
        "refund revokes archive access",
    )
    ck(
        "qa-new"
        not in BeautifulSoup(s.get(base + "/module/qa-old").text, "html.parser")
        .select_one("article")
        .text,
        "switch hides automatic candidates",
    )
    for host, route, context in [
        ("localhost", "/qa-not-found", "catalog"),
        ("docs.localhost", "/qa-not-found", "docs"),
        ("localhost", "/forum/qa-nothing", "forum"),
    ]:
        r = requests.get(base + route, headers={"Host": host, "Accept": "text/html"})
        ck(
            r.status_code == 404 and f'data-search-context="{context}"' in r.text,
            (host, context),
        )
        r = requests.get(
            base + "/api/v1/search/suggestions",
            params={"q": "qa", "context": context},
            headers={"Host": host},
        )
        ck(r.ok and "modules" in r.json(), "suggestions " + context)
    no_file = s.get(base + "/module/qa-new/download/" + paidfile)
    ck(
        no_file.status_code == 404
        and sql("select count(*) from module_file_issues where free") == "3",
        "wrong file denied without counting",
    )
    sql(f"update cloudpayments_orders set smoke=true where order_id='{order}'")
    ck(
        sql(f"select count(*) from seller_trade_operations where order_id='{order}'")
        == "0",
        "smoke transactions excluded",
    )
    # Verify both the reconciliation gate and navigation beyond fifty orders.
    bank = sql(
        f"INSERT INTO orders(buyer_id,provider,status,total_kopecks,paid_at) VALUES('{uid}','bank_invoice','paid',10000,now()) RETURNING id"
    )
    sql(f"""INSERT INTO business_orders(order_id,organization_id,bank_id,buyer_data,billing_snapshot,is_test)
    VALUES('{bank}','qa','qa','{{}}','{{}}',false);
    INSERT INTO order_items(order_id,module_id,seller_id,qty,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks)
    VALUES('{bank}','{src}','{uid}',1,10000,10000,0,10000)""")
    ck(
        sql(f"SELECT count(*) FROM seller_trade_operations WHERE order_id='{bank}'")
        == "0",
        "unreconciled invoice excluded",
    )
    sql(f"UPDATE business_orders SET reconciliation='verified' WHERE order_id='{bank}'")
    ck(
        sql(f"SELECT count(*) FROM seller_trade_operations WHERE order_id='{bank}'")
        == "1"
        and s.get(base + "/module/qa-old/download/" + paidfile).ok,
        "verified invoice unlocks archive",
    )
    history = sql(f"""WITH added AS (
      INSERT INTO orders(buyer_id,provider,status,total_kopecks,created_at)
      SELECT '{uid}','cloudpayments','pending',10000,now()-n*interval '1 day' FROM generate_series(1,60) n RETURNING id,created_at),
      checkout AS (INSERT INTO cloudpayments_orders(order_id,is_test,email) SELECT id,false,'qa@example.invalid' FROM added),
      items AS (INSERT INTO order_items(order_id,module_id,seller_id,qty,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks)
        SELECT id,'{src}','{uid}',1,10000,10000,0,10000 FROM added)
      SELECT id FROM added ORDER BY created_at LIMIT 1""")
    ck(
        history not in s.get(base + "/account").text
        and history in s.get(base + "/account?orders_page=4").text,
        "oldest order available beyond first fifty",
    )
except Exception:
    print("Fixture", name, flush=True)
    print(docker("logs", "--tail", "20", app))
    raise
finally:
    for n in [app, db]:
        subprocess.run(
            ["docker", "rm", "-fv", n],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
    subprocess.run(
        ["docker", "network", "rm", name],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
