"""Generate a synthetic MSPOS task on an isolated, fully migrated PostgreSQL 19."""
from pathlib import Path
import json
import re
import subprocess
import uuid

root = Path(__file__).resolve().parents[1]
src = (root.parents[1] / 'crates/app/src/routes/mspos.rs').read_text()
query, = re.findall(r'"(WITH next AS \(SELECT j.id FROM mspos_jobs[^"]+)"', src)
fixture = (root / 'stand/offset.sql').read_text()
m = root.parents[1] / 'migrations'
views = next(m.glob('*197_npd*')).read_text()
sale = next(m.glob('*199_sale*')).read_text()
views += sale[sale.index('CREATE VIEW'):sale.index('CREATE FUNCTION protect')]
fixture = fixture.replace('-- VIEWS', views.replace('CREATE VIEW ', 'CREATE TEMP VIEW ').replace('FUNCTION queue_sale_fee', 'FUNCTION pg_temp.queue_sale_fee'))
sql = fixture.replace('-- PULL_QUERY', 'PREPARE pull AS ' + query + ';')
name = 'miro-offset-' + uuid.uuid4().hex
subprocess.run(['docker', 'run', '--name', name, '--rm', '-d', '--network=none',
                '--tmpfs', '/var/lib/postgresql', '-e', 'POSTGRES_HOST_AUTH_METHOD=trust',
                'postgres:19-bookworm'], check=True, stdout=subprocess.DEVNULL)
try:
    docker = ['docker', 'exec', '-i', name]
    subprocess.run(docker + ['sh', '-ec', 'until pg_isready -U postgres -h 127.0.0.1; do sleep 1; done'],
                   timeout=45, check=True, stdout=subprocess.DEVNULL)
    psql = docker + ['psql', '-XAtq', '-U', 'postgres', '-v', 'ON_ERROR_STOP=1']
    migrations = sorted((root.parents[1] / 'migrations').glob('*.sql'))
    subprocess.run(psql, input='SET client_min_messages=warning;\n' +
                   '\n'.join("BEGIN;\n" + p.read_text() + "\nCOMMIT;" for p in migrations if not p.name.endswith('.down.sql')),
                   text=True, check=True, stdout=subprocess.DEVNULL)
    # Resolve all static queries against the migrated schema, including parameter types.
    card = (root.parents[1] / 'crates/app/src/routes/exchange_cards.rs').read_text()
    queries = re.findall(r'"((?:SELECT|WITH|INSERT|UPDATE) [^"]+)"', card)
    assert len(queries) >= 20
    for route, start in [('npd', 'SELECT label,stamp,amount,status'), ('fiscal_review', 'SELECT j.id,coalesce')]:
        source = (root.parents[1] / f'crates/app/src/routes/{route}.rs').read_text()
        statement, = re.findall(r'"(' + re.escape(start) + r'[^"]+)"', source)
        queries.append(statement)
    subprocess.run(psql, input=''.join(f'PREPARE card{i} AS {q};\n' for i, q in enumerate(queries)),
                   text=True, check=True, stdout=subprocess.DEVNULL)
    subprocess.run(psql, input=(root / 'stand/exchange.sql').read_text(), text=True, check=True, stdout=subprocess.DEVNULL)
    subprocess.run(psql, input=(root / 'stand/agency.sql').read_text().replace('-- PULL_QUERY', 'PREPARE agency_pull AS ' + query + ';'), text=True, check=True, stdout=subprocess.DEVNULL)
    result = subprocess.run(psql, input=sql, text=True, check=True, stdout=subprocess.PIPE)
    task = json.loads(result.stdout)
    assert task['source'] == 'mspos-npd-offset-v3' and task['amount'] == 15007
    print(json.dumps(task, ensure_ascii=False))
finally:
    subprocess.run(['docker', 'rm', '-f', name], check=True, stdout=subprocess.DEVNULL)
