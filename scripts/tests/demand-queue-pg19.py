"""Integration test against a disposable, offline, memory-backed PostgreSQL 19.

Run with python3 scripts/tests/demand-queue-pg19.py. Never reads DATABASE_URL,
opens a host port, runs the application or sends notifications.
"""
from pathlib import Path
import re
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]


def statements():
    for path in ('services/ops', 'routes/ecosystem'):
        src = (ROOT / f'crates/app/src/{path}.rs').read_text()
        for name, query in re.findall(r'const (\w+): &str =\s*"\n(.*?)";', src, re.S):
            if name.endswith('_DEMAND') or name in ('WATCH_UPSERT', 'DEMAND_RECIPIENT'):
                yield f'PREPARE {name} AS {query};\n'


SCENARIO = r"""
BEGIN;
INSERT INTO users(username,email,display_name,ref_code,email_verified_at)
VALUES ('demotestbuyer','qa@example.org','QA','demotestbuyer',now()) RETURNING id AS uid \gset
UPDATE site_push_settings SET web_push_enabled=true,disabled_types='{}';
INSERT INTO web_push_subscriptions(id,user_id,endpoint,p256dh,auth_secret)
VALUES (uuidv7(),:'uid','https://push.example.org/qa','test','test');
EXECUTE WATCH_UPSERT(:'uid','SEO','OpenCart 4') \gset w_
EXECUTE WATCH_UPSERT(:'uid','SEO','OpenCart 4');
INSERT INTO modules(seller_id,category_id,slug,title,short_summary,status,compatible_builds,demand_topics,is_demo,is_free)
SELECT seller_id,category_id,'demandtest','QA','Тест','published','{oc30}','{SEO}',false,true FROM modules LIMIT 1 RETURNING id AS mid \gset
EXECUTE ENQUEUE_DEMAND;
DO $$BEGIN ASSERT NOT EXISTS (SELECT FROM demand_watch_deliveries);END$$;
UPDATE modules SET compatible_builds='{oc30,oc41}' WHERE slug='demandtest';
EXECUTE ENQUEUE_DEMAND;
EXECUTE ENQUEUE_DEMAND;
DO $$BEGIN
ASSERT (SELECT count(*) FROM user_notifications WHERE dedupe_key LIKE 'demand-watch:%')=1;
ASSERT (SELECT count(*) FROM web_push_outbox WHERE tag LIKE 'demand-watch:%')=1;
ASSERT (SELECT count(*) FROM demand_watch_deliveries)=1;
END$$;
EXECUTE CLAIM_DEMAND \gset j_
EXECUTE CLAIM_DEMAND;
DO $$BEGIN ASSERT (SELECT attempts=1 FROM demand_watch_deliveries);END$$;
EXECUTE DEMAND_RECIPIENT(:'j_id',:'j_claim');
EXECUTE FINISH_DEMAND(:'j_id',:'j_claim',false);
DO $$BEGIN
ASSERT (SELECT attempts=1 AND email_sent_at IS NULL AND next_attempt>now() FROM demand_watch_deliveries);
ASSERT NOT EXISTS (SELECT FROM developer_demand_watches WHERE notified_at IS NOT NULL);
END$$;
UPDATE demand_watch_deliveries SET next_attempt=now();
EXECUTE CLAIM_DEMAND \gset k_
EXECUTE FINISH_DEMAND(:'j_id',:'j_claim',true);
DO $$BEGIN ASSERT NOT EXISTS (SELECT FROM developer_demand_watches WHERE notified_at IS NOT NULL);END$$;
EXECUTE FINISH_DEMAND(:'k_id',:'k_claim',true);
DO $$BEGIN
ASSERT (SELECT attempts=2 AND email_sent_at IS NOT NULL AND channel='email_and_bell' FROM demand_watch_deliveries);
ASSERT EXISTS (SELECT FROM developer_demand_watches WHERE notified_at IS NOT NULL);
END$$;
EXECUTE WATCH_UPSERT(:'uid','SEO','OpenCart 4') \gset n_
EXECUTE CANCEL_DEMAND(:'n_id',:'n_generation');
UPDATE developer_demand_watches SET unsubscribed_at=now() WHERE unsubscribe_token=:'w_unsubscribe_token';
DO $$BEGIN
ASSERT (SELECT generation=2 AND unsubscribed_at IS NULL AND notified_at IS NULL FROM developer_demand_watches);
ASSERT (SELECT state='skipped' FROM web_push_outbox WHERE tag LIKE 'demand-watch:%');
END$$;
ROLLBACK;
"""


def main():
    cid = subprocess.check_output(
        ['docker', 'run', '--pull=never', '--rm', '-d', '--network=none',
         '--tmpfs', '/var/lib/postgresql', '-e', 'POSTGRES_HOST_AUTH_METHOD=trust',
         'postgres:19-bookworm'], text=True).strip()
    try:
        for _ in range(60):
            if not subprocess.run(['docker', 'exec', cid, 'pg_isready', '-h', '127.0.0.1',
                                   '-U', 'postgres'], stdout=subprocess.DEVNULL).returncode:
                break
            time.sleep(.25)
        else:
            raise TimeoutError('postgres startup')
        sql = ''.join('BEGIN;\n' + f.read_text() + '\nCOMMIT;\n'
                      for f in sorted((ROOT / 'migrations').glob('*.sql')))
        sql += ''.join(statements()) + SCENARIO
        subprocess.run(['docker', 'exec', '-i', cid, 'psql', '-Xq', '-U', 'postgres',
                        '-v', 'ON_ERROR_STOP=1'], input=sql, text=True, check=True,
                       stdout=subprocess.DEVNULL)
        print('Demand queue integration passed')
    finally:
        subprocess.run(['docker', 'stop', '-t', '1', cid], check=True,
                       stdout=subprocess.DEVNULL)


if __name__ == '__main__':
    main()
