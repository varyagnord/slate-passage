"""Private Red queue for a trusted EasyTokens adapter. No network listener."""
import hashlib
import json
import os
from pathlib import Path
import re
import sqlite3
import sys
import time
import uuid
from contextlib import contextmanager


@contextmanager
def queue(home):
    path = home / "jobs" / "images.sqlite"
    if path.is_symlink():
        raise ValueError("Invalid database")
    fd = os.open(path, os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    os.close(fd)
    db = sqlite3.connect(path, timeout=4)
    db.row_factory = sqlite3.Row
    try:
        db.execute("""CREATE TABLE IF NOT EXISTS jobs(
            id TEXT PRIMARY KEY, owner TEXT NOT NULL, idem TEXT NOT NULL,
            digest TEXT NOT NULL, prompt TEXT, state TEXT NOT NULL, batch TEXT,
            created INTEGER NOT NULL, updated INTEGER NOT NULL, result BLOB,
            UNIQUE(owner,idem))""")
        db.execute("CREATE TABLE IF NOT EXISTS inputs(id TEXT PRIMARY KEY, source BLOB NOT NULL)")
        db.execute("CREATE TABLE IF NOT EXISTS edit_profile(id TEXT PRIMARY KEY, steps INTEGER NOT NULL)")
        db.execute("BEGIN IMMEDIATE")
        now = int(time.time())
        db.execute("DELETE FROM jobs WHERE updated<? AND state IN ('expired','cancelled','failed')", (now-86400,))
        db.execute("""UPDATE jobs SET state='expired', result=NULL, prompt=NULL, updated=?
                    WHERE (state='ready' AND updated<?) OR
                          (state IN ('queued','running') AND updated<?)""", (now, now-3600, now-1200))
        yield db
        db.execute("DELETE FROM inputs WHERE id NOT IN (SELECT id FROM jobs WHERE state IN ('queued','running'))")
        db.execute("DELETE FROM edit_profile WHERE id NOT IN (SELECT id FROM inputs)")
        db.commit()
    finally:
        db.close()


def command(home, action, owner, key, prompt=None, source=None):
    """Owner is derived by the authenticated gateway, never by its customer."""
    if not re.fullmatch("[0-9a-f]{64}", owner) or not re.fullmatch("[0-9a-f]{32}", key):
        raise ValueError("Invalid scope or key")
    now = int(time.time())
    with queue(home) as db:
        if action == "submit":
            if not isinstance(prompt, str) or not 8 <= len(prompt.strip()) <= len(prompt) <= 900:
                raise ValueError("Invalid scene")
            if source is not None and not 0 < len(source) <= 17*1024*1024:
                raise ValueError("Invalid source")
            digest = hashlib.sha256(prompt.encode() + (b"\0" + source if source else b"")).hexdigest()
            row = db.execute("SELECT id,digest FROM jobs WHERE owner=? AND idem=?", (owner,key)).fetchone()
            if row:
                if row["digest"] != digest:
                    raise ValueError("Idempotency conflict")
                return row["id"]
            count, own = db.execute("SELECT count(*),sum(owner=?) FROM jobs WHERE state IN ('queued','running','ready')", (owner,)).fetchone()
            if count >= 64 or (own or 0) >= 8 or db.execute("SELECT count(*) FROM jobs").fetchone()[0] >= 4096:
                raise ValueError("Queue full")
            job = hashlib.sha256((owner+key).encode()).hexdigest()[:32]
            db.execute("INSERT INTO jobs VALUES (?,?,?,?,?,'queued',NULL,?,?,NULL)",
                       (job,owner,key,digest,prompt,now,now))
            if source:
                db.execute("INSERT INTO inputs VALUES(?,?)",(job,source))
                steps = json.loads(source)["steps"] if source.startswith(b"{") else 40
                if type(steps) != int or steps not in (4,8,40):
                    raise ValueError("Invalid steps")
                db.execute("INSERT INTO edit_profile VALUES(?,?)",(job,steps))
            return job
        if action == "cancel":
            db.execute("""UPDATE jobs SET state='cancelled', prompt=NULL, updated=?
                          WHERE id=? AND owner=? AND state='queued'""", (now,key,owner))
        row = db.execute("SELECT state,result FROM jobs WHERE id=? AND owner=?", (key,owner)).fetchone()
        if row and action in ("status", "cancel"):
            return row["state"]
        if row and action == "result" and row["state"] == "ready":
            return row["result"]
        raise ValueError("Unavailable")


def claim(home, batch):
    if not (home / "jobs/images.sqlite").exists():
        return []
    with queue(home) as db:
        # Keep six places for editorial. Round-robin within each bounded batch.
        rows = db.execute("""SELECT id,prompt FROM jobs WHERE state='queued' AND id NOT IN (SELECT id FROM inputs)
            ORDER BY row_number() OVER (PARTITION BY owner ORDER BY created,rowid),created,rowid
            LIMIT 6""").fetchall()
        db.executemany("UPDATE jobs SET state='running', batch=?, updated=? WHERE id=?",
                       [(batch,int(time.time()),r["id"]) for r in rows])
        return [(r["id"],r["prompt"]) for r in rows]


def claim_edit(home, batch, preferred=None):
    if not (home / "jobs/images.sqlite").exists():
        return None
    with queue(home) as db:
        row=db.execute("""SELECT j.id,j.prompt,i.source FROM jobs j JOIN inputs i ON i.id=j.id
                  LEFT JOIN edit_profile p ON p.id=j.id
                  WHERE j.state='queued'
                  ORDER BY CASE WHEN j.created<=? THEN 0 WHEN p.steps=? THEN 1 ELSE 2 END,
                           j.created,j.rowid LIMIT 1""", (int(time.time())-30, preferred)).fetchone()
        if not row:
            return None
        db.execute("UPDATE jobs SET state='running',batch=?,updated=? WHERE id=?",
                   (batch,int(time.time()),row["id"]))
        return tuple(row)


def finish(home, batch, ids, run, ready):
    if not ids:
        return
    with queue(home) as db:
        for i,job in enumerate(ids):
            data = None
            if ready:
                path = run / f"cover-{i}.avif"
                if path.is_symlink() or not 0 < path.stat().st_size <= 4194304:
                    raise ValueError("Invalid result")
                data = path.read_bytes()
            db.execute("""UPDATE jobs SET state=?,result=?,prompt=NULL,updated=?
                     WHERE id=? AND batch=? AND state='running'""",
                       ("ready" if ready else "failed",data,int(time.time()),job,batch))


if __name__ == "__main__":
    os.umask(0o077)
    payload = json.loads(sys.stdin.buffer.read(8193))
    answer = command(Path.home() / "miro-art", **payload)
    if isinstance(answer, bytes):
        sys.stdout.buffer.write(answer)
    else:
        print(answer)
