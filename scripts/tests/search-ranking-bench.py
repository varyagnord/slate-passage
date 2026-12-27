"""Run from repo root with psycopg 3 and BENCH_DATABASE_URL pointing at a QA fixture."""
import os
from pathlib import Path
from statistics import median

import psycopg

routes = Path("crates/app/src/routes")
# The multilingual branch retains the original semantics for Russian too.
reference = (routes / "search.rs").read_text().split('include_str!("search_modules_ru.sql")')[1].split('"')[1]
optimized = (routes / "search_modules_ru.sql").read_text()
names = ("reference_search", "optimized_search")
with psycopg.connect(os.environ["BENCH_DATABASE_URL"]) as db:
    db.execute("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
    db.execute("SET LOCAL statement_timeout = '10s'")
    for name, query in zip(names, (reference, optimized)):
        db.execute(f"PREPARE {name}(text[],text,text,text,bool,text,int) AS {query}")

    def execute(name, term, filters="NULL,NULL,false,NULL", limit=4, explain=False):
        # Only constants from the test matrix enter this statement.
        prefix = "EXPLAIN (ANALYZE, BUFFERS, TIMING OFF, FORMAT JSON) " if explain else ""
        return db.execute(f"{prefix}EXECUTE {name}(ARRAY['{term}'],'ru',{filters},{limit})").fetchall()

    filters = ("NULL,NULL,false,NULL", "'4.x',NULL,false,NULL", "NULL,'8.3',false,NULL",
               "NULL,NULL,true,NULL", "NULL,NULL,false,'oc4'")
    hits = 0
    for term in ("bench", "bench-856", "strizh", "strizh-passkeys", "fixture", "авторизация", "оплата", "банк", "zzzzzz"):
        for combination in filters:
            for limit in (4, 8):
                old, new = (execute(name, term, combination, limit) for name in names)
                assert old == new, (term, combination, limit)
                hits += len(old)
    assert hits, "Seed published searchable modules first"
    print("90 equivalent cases, returned rows", hits)
    for mode in ("force_custom_plan", "force_generic_plan"):
        db.execute(f"SET LOCAL plan_cache_mode = {mode}")
        times = {name: [] for name in names}
        for i in range(6):
            for term in ("zzzzzz", "bench-856", "strizh"):
                for name in names if i % 2 else reversed(names):
                    times[name].append(execute(name, term, explain=True)[0][0][0]["Execution Time"])
        for name, ms in times.items():
            print(mode, name, len(ms), "median ms", round(median(ms), 3))
