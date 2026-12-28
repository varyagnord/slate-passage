"""Regression checks. Pipe --sql to psql -v ON_ERROR_STOP=1 on a migrated test DB."""
from pathlib import Path
import re
import sys

root = Path(__file__).resolve().parents[2]
src = root / 'crates/app/src'
files = ['routes/oss_curator','services/oss_autopilot','routes/categories','routes/catalog','routes/seller_products','routes/transfers','routes/oss_card','services/oss_card']
queries = []
for name in files:
    text = (src / (name+'.rs')).read_text()
    for sql in re.findall(r'"((?:SELECT|WITH|INSERT|UPDATE|DELETE) [^"]+)"', text):
        if '{' in sql or '\\' in sql:
            continue
        if name in files[:3] or name.endswith('/oss_card') or any(k in sql for k in ('oss_', 'listing_kind', 'import_rows', 'lower(btrim(title))')):
            queries.append(sql)
assert len(queries) >= 30
if '--sql' in sys.argv:
    print('BEGIN;')
    for i, sql in enumerate(queries):
        aliases = {"INSERT INTO oss_autopilot_drafts(": "draft", "SELECT m.id,c.id,": "proof", "INSERT INTO oss_claim_requests": "claim",
                   "UPDATE oss_claim_requests SET status=$2": "decide", "UPDATE modules SET seller_id=CASE": "transfer"}
        name = next((alias for prefix, alias in aliases.items() if sql.startswith(prefix)), f'verify_{i}')
        print(f'PREPARE {name} AS {sql};')
    print((root / "scripts/tests/oss-v62.sql").read_text())
    print("DO $$ BEGIN ASSERT (SELECT NOT enabled FROM oss_autopilot_settings WHERE id=1); END $$;")
    print('ROLLBACK;')
else:
    route = (src / 'routes/oss_curator.rs').read_text()
    for term in ('proof_in_readme','current_lab_evidence',"r.security_scan_status='clean'",'require_same_origin','FOR UPDATE','pending_review','archive_sha256=i.sha'):
        assert term in route, term
    live = (root / 'crates/templates/static/js/live-hub.js').read_text()
    assert "'miro-live-bus:' + scope" in live and "'miro-live-ws-leader:' + scope" in live
    print(f'v62 checks OK, {len(queries)} SQL statements ready')
