"""Generate a read-only PostgreSQL 19 contract check. Pipe stdout to psql -X."""

import re
from pathlib import Path

source = (
    Path(__file__).resolve().parents[2] / "crates/app/src/services/web_push.rs"
).read_text()
batch = source.split("pub async fn process_outbox_batch", 1)[1]
claim = re.search(r'"(WITH expired AS .*?)",', batch, re.S)
if not claim:
    raise RuntimeError("Cannot locate worker query")
types = {
    "Uuid": "uuid",
    "String": "text",
    "bool": "boolean",
    "i16": "smallint",
    "i32": "integer",
    "i64": "bigint",
}
decoder = batch.split(".try_map(", 1)[1].split(".fetch_all(", 1)[0]
columns = re.findall(r"try_get::<(\w+),\s*_>\((\d+)\)", decoder)
if not columns or [int(i) for _, i in columns] != list(range(len(columns))):
    raise RuntimeError("Check the sqlx decoder")
expected = ", ".join("'" + types[t] + "'::regtype" for t, _ in columns)
# PREPARE resolves the RETURNING types without running the statement.
print(r"\set ON_ERROR_STOP on")
print("BEGIN READ ONLY;")
print("PREPARE push_contract(bigint,smallint,smallint) AS", claim[1], ";")
print(f"""
DO $$
DECLARE actual regtype[];
BEGIN
  SELECT result_types INTO STRICT actual FROM pg_prepared_statements WHERE name='push_contract';
  IF actual IS DISTINCT FROM ARRAY[{expected}] THEN
    RAISE EXCEPTION 'Web Push SQL and decoder disagree. PostgreSQL returned %',actual;
  END IF;
END $$;
DEALLOCATE push_contract;
ROLLBACK;
""")
