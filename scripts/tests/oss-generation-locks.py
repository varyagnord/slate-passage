"""Emit a rollback-only integration test for psql on the disposable OSS test DB."""
from pathlib import Path
import re

root = Path(__file__).resolve().parents[2]
route = (root / "crates/app/src/routes/oss_card.rs").read_text()
fixture = (root / "scripts/tests/oss-studio.sql").read_text()
# Use the actual reservation query to catch accidental serialization of independent work.
[query] = re.findall(r'"(UPDATE oss_cards c SET ai_started_at=now\(\)[^"]+)"', route)
assert 'bind(data.kind != "cover")' in route
before, after = fixture.split("    UPDATE oss_cards SET revision=", 1)
print(before + """
    DECLARE
        q text := $stmt$""" + query + """$stmt$;
        affected bigint;
    BEGIN
        -- A second image, stale text and a duplicate text request must not be billed.
        EXECUTE q USING candidate,0,false;
        GET DIAGNOSTICS affected=ROW_COUNT;
        ASSERT affected=0;
        EXECUTE q USING candidate,1,true;
        GET DIAGNOSTICS affected=ROW_COUNT;
        ASSERT affected=0;
        EXECUTE q USING candidate,0,true;
        GET DIAGNOSTICS affected=ROW_COUNT;
        ASSERT affected=1;
        EXECUTE q USING candidate,0,true;
        GET DIAGNOSTICS affected=ROW_COUNT;
        ASSERT affected=0;
    END;
    UPDATE oss_cards SET revision=""" + after)
