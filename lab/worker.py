"""Private queue runner. Use a dedicated DB role. No database URL, credential or mutable disk goes to the lab host."""

import argparse
import hashlib
import io
import json
import os
import re
import subprocess
import sys
import tarfile
import tempfile
import time
from pathlib import Path
import psycopg
from psycopg.types.json import Jsonb
from PIL import Image

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "scripts"))
from release_docs_draft import scan  # noqa: E402

HOST = os.environ.get("LAB_SSH_HOST", "red")
if HOST not in {"red", "blue"}:
    raise ValueError("Invalid lab host")
Image.MAX_IMAGE_PIXELS = 8000000
FILES = ("start.sh", "check.py", "screens.py")
UNIVERSAL_ENABLED = os.environ.get("LAB_UNIVERSAL_ENABLED", "1") != "0"
DEEP_SLUGS = {"strizh", "strizh-lite"}


def sha(data):
    return hashlib.sha256(data).hexdigest()


def digest_files(paths):
    h = hashlib.sha256()
    for path in paths:
        with path.open("rb") as f:
            for chunk in iter(lambda: f.read(1024**2), b""):
                h.update(chunk)
    return h.hexdigest()


def ensure(ok, reason):
    if not ok:
        raise ValueError(reason)


def profile_for_slug(slug):
    if slug == "strizh":
        return "strizh"
    if slug == "strizh-lite":
        return "strizh_lite"
    return "generic_ocmod"


def invoke(oc, slug, new, old=None, fail=False, profile=None):
    mode = "upgrade" if old else "clean"
    prof = profile or profile_for_slug(slug)
    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        job = d / "input"
        job.mkdir()
        for name in FILES:
            (job / name).write_bytes((HERE / name).read_bytes())
        (job / "job.json").write_text(
            json.dumps(
                dict(
                    oc=oc,
                    slug=slug,
                    profile=prof,
                    scenario=mode,
                    simulate_failure=fail,
                )
            )
        )
        (job / "new.zip").write_bytes(new)
        if old:
            (job / "old.zip").write_bytes(old)
        subprocess.run(
            [
                "mksquashfs",
                job,
                d / "in",
                "-no-progress",
                "-quiet",
                "-noappend",
                "-all-root",
            ],
            check=True,
            timeout=45,
        )
        ssh = [
            "ssh",
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=30",
            "-o",
            "ServerAliveInterval=20",
            "-o",
            "ServerAliveCountMax=3",
        ]
        if os.getenv("LAB_SSH_SOCKET"):
            ssh += ["-S", os.environ["LAB_SSH_SOCKET"]]
        with (d / "in").open("rb") as f, (d / "out").open("wb") as out:
            subprocess.run(
                [
                    *ssh,
                    HOST,
                    "sudo",
                    "-n",
                    "/usr/local/sbin/miro-lab-submit"
                    if HOST == "red"
                    else "/usr/local/sbin/miro-lab-run",
                ],
                stdin=f,
                stdout=out,
                stderr=subprocess.DEVNULL,
                check=True,
                timeout=380,
            )
        ensure((d / "out").stat().st_size <= 33554432, "result cap")
        images = {}
        report = None
        with tarfile.open(d / "out", mode="r:") as tar:
            for item in tar:
                if item.isdir():
                    continue
                name = item.name.removeprefix("./")
                ensure(
                    item.isfile() and item.size <= 8388608 and len(images) <= 12,
                    "bad result",
                )
                data = tar.extractfile(item).read()
                if name == "report.json":
                    ensure(len(data) <= 32768 and report is None, "bad receipt")
                    report = json.loads(data)
                else:
                    ensure(
                        re.fullmatch(
                            r"(settings|storefront|product|login|mobile|smsru|smsaero|smsc|smsprofi|extra_[1-4])\.png",
                            name,
                        )
                        and name not in images,
                        "bad evidence name",
                    )
                    im = Image.open(io.BytesIO(data), formats=["PNG"])
                    ensure(im.width * im.height < 8000000, "image too large")
                    buf = io.BytesIO()
                    im.convert("RGB").save(buf, format="PNG")
                    images[name] = buf.getvalue()
        ensure(
            report
            and report["scenario"] == mode
            and report["slug"] == slug
            and report["oc"] == oc,
            "wrong receipt",
        )
        if report["passed"] is True:
            ensure(
                report.get("network_isolation") == "loopback_only",
                "network isolation unverified",
            )
            if prof in ("strizh", "strizh_lite"):
                ensure(
                    {"login.png", "settings.png", "mobile.png"} <= images.keys(),
                    "missing evidence",
                )
            else:
                ensure(
                    {"storefront.png", "product.png"} <= images.keys(),
                    "missing generic evidence",
                )
            ensure(
                re.fullmatch(r"[0-9.]{3,24}", report["cms"])
                and re.fullmatch(r"[0-9.]{3,16}", report["php"]),
                "bad profile",
            )
        return report, images


def previous(con, module, version, variant, required=True):
    if not version:
        if required:
            ensure(False, "previous approved variant required")
        return None
    rows = con.execute(
        """SELECT f.storage_key,f.sha256_hex,f.label FROM module_release_files f JOIN module_releases r ON f.release_id=r.id
        WHERE r.module_id=%s AND r.version=%s AND r.release_status='approved'""",
        (module, version),
    ).fetchall()
    selected = [
        (k, h)
        for k, h, label in rows
        if "2.1" not in label and ("4.x" in label) == (variant == "oc4")
    ]
    if len(selected) != 1:
        if required:
            ensure(False, "previous approved variant required")
        return None
    key, h = selected[0]
    ensure(re.fullmatch("[a-f0-9]{64}", h), "invalid digest")
    if os.getenv("LAB_HASH_CACHE"):
        key = h + ".zip"
    ensure(re.fullmatch("[a-zA-Z0-9_-]+[.]zip", key), "unsafe previous storage key")
    file = Path(os.environ["RELEASE_DIR"]) / key
    if os.getenv("LAB_HASH_CACHE") and not file.exists():
        raise FileNotFoundError("baseline sync pending")
    ensure(
        not file.is_symlink() and file.stat().st_size <= 33554432,
        "previous file missing",
    )
    data = file.read_bytes()
    ensure(sha(data) == h, "previous hash mismatch")
    return data


last_cleanup = -3600
last_probe = None
reachable = False


def pulse(con):
    global last_probe, reachable
    now = time.monotonic()
    if last_probe is None or now - last_probe >= 90:
        last_probe = now
        reachable = False
        check = (
            ["systemctl", "is-active", "--quiet", "miro-lab.socket"]
            if HOST == "red"
            else ["test", "-x", "/usr/local/sbin/miro-lab-run"]
        )
        try:
            reachable = (
                subprocess.run(
                    ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", HOST, *check],
                    timeout=15,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                ).returncode
                == 0
            )
        except subprocess.TimeoutExpired:
            return False
        if reachable:
            con.execute(
                """INSERT INTO lab_heartbeat(host) VALUES (%s)
                ON CONFLICT(singleton) DO UPDATE SET seen_at=now(),host=excluded.host""",
                (HOST,),
            )
    return reachable


def cleanup_expired_inputs(con):
    """GR-10: Clear raw release_inputs bytes after 7 days for non-active candidates."""
    con.execute(
        """UPDATE release_inputs i
           SET content = NULL
           FROM release_candidates c
           WHERE i.candidate_id = c.id
             AND i.content IS NOT NULL
             AND c.created_at < now() - interval '7 days'
             AND coalesce(c.background, c.state) IN ('passed','reverted','off')"""
    )


def claim_job(con):
    if not pulse(con):
        return None
    global last_cleanup
    if time.monotonic() - last_cleanup >= 3600:
        cleanup_expired_inputs(con)
        last_cleanup = time.monotonic()
    con.execute(
        """UPDATE release_candidates SET
        state=CASE WHEN background IS NULL THEN 'failed' ELSE state END,
        background=CASE WHEN background IS NOT NULL THEN 'failed' END,claim=NULL
        WHERE coalesce(background,state)='running' AND lease_until<now() AND attempts>=5"""
    )
    slug_filter = (
        "TRUE" if UNIVERSAL_ENABLED else "m.slug IN ('strizh','strizh-lite')"
    )
    return con.execute(
        f"""WITH picked AS (SELECT c.id FROM release_candidates c JOIN modules m ON m.id=c.module_id AND m.seller_id=c.seller_id
      WHERE {slug_filter} AND release_lab_mode(m.id) NOT IN ('pause','off')
      AND c.superseded_by IS NULL
      AND (%s::uuid IS NULL OR c.seller_id=%s::uuid) AND (c.background IS NOT NULL OR c.revision=m.edit_revision)
      AND c.attempts<5 AND (coalesce(c.background,c.state)='queued' OR
        (coalesce(c.background,c.state)='running' AND c.lease_until<now()))
      ORDER BY c.priority DESC, (m.status = 'published') DESC, c.created_at ASC LIMIT 1 FOR UPDATE OF c SKIP LOCKED)
      UPDATE release_candidates c SET state=CASE WHEN c.background IS NULL THEN 'running' ELSE c.state END,
         background=CASE WHEN c.background IS NOT NULL THEN 'running' END,
         attempts=attempts+1,claim=uuidv7(),lease_until=now()+interval '10 minutes'
      FROM picked p,modules m WHERE p.id=c.id AND m.id=c.module_id
      RETURNING c.id,c.claim,m.slug,c.module_id,c.previous_version,c.manifest,c.lab_profile""",
        (os.getenv("LAB_OWNER"),) * 2,
    ).fetchone()


def end_run(con, cid, claim, outcome, report):
    return con.execute(
        """UPDATE release_candidates SET
        state=CASE WHEN background IS NULL THEN %s ELSE state END,
        background=CASE WHEN background IS NOT NULL THEN %s END,
        claim=NULL,lease_until=NULL,report=%s,attempts=attempts-%s
        WHERE id=%s AND claim=%s AND coalesce(background,state)='running'""",
        (
            outcome,
            "passed" if outcome == "review" else outcome,
            Jsonb(report),
            int(outcome == "queued"),
            cid,
            claim,
        ),
    ).rowcount


def once(con):
    job = claim_job(con)
    if not job:
        return False
    cid, claim, slug, mid, prev, manifest, lab_profile = job
    prof = lab_profile or profile_for_slug(slug)
    is_deep = prof in ("strizh", "strizh_lite")
    results = []
    screens = {}
    summary = {
        "host": HOST,
        "profile": prof,
        "network_isolation": "unverified",
        "variants": {},
        "runs": [],
    }
    try:
        blobs = {
            var: bytes(blob)
            for var, blob in con.execute(
                "SELECT variant,content FROM release_inputs WHERE candidate_id=%s AND content IS NOT NULL",
                (cid,),
            )
        }
        ensure(bool(blobs), "release inputs missing")
        paths = [
            HERE.parent / "target/lab" / name
            for name in ("linux", "boot.gz", "os.sqfs", "cms.sqfs")
        ] + [HERE / "vm-run"]
        ssh = ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=30"]
        if os.getenv("LAB_SSH_SOCKET"):
            ssh += ["-S", os.environ["LAB_SSH_SOCKET"]]
        actual = subprocess.check_output(
            [
                *ssh,
                HOST,
                "sudo",
                "-n",
                "sha256sum",
                *["/var/lib/miro-lab/" + p.name for p in paths[:-1]],
                "/usr/local/sbin/miro-lab-run",
            ],
            timeout=60,
        )
        pins = (
            json.loads(Path(os.environ["LAB_PINS"]).read_text())
            if os.getenv("LAB_PINS")
            else None
        )
        ensure(
            [row.split()[0].decode() for row in actual.splitlines()]
            == (pins["files"] if pins else [digest_files([p]) for p in paths]),
            "Lab image mismatch",
        )
        img = pins["image"] if pins else digest_files(paths)
        runner = digest_files([HERE / name for name in FILES])
        baseline = {}
        active_variants = ["legacy", "oc4"] if is_deep else [v for v in ("legacy", "oc4") if v in blobs]
        for var in active_variants:
            prev_blob = previous(con, mid, prev, var, required=is_deep or bool(prev))
            baseline[var] = prev_blob
            before, prior = scan(prev_blob) if prev_blob else ({}, [])
            after, labels = scan(blobs[var])
            summary["variants"][var] = {
                "changed": sum(
                    before.get(k) != after.get(k) for k in before.keys() | after.keys()
                ),
                "new_controls": len(set(labels) - set(prior)),
                "sha256": sha(blobs[var]),
                "previous_sha256": sha(prev_blob) if prev_blob else "",
            }

        target_ocs = [
            oc
            for oc in ("3", "23", "4")
            if ("oc4" if oc == "4" else "legacy") in active_variants
        ]
        for oc in target_ocs:
            var = "oc4" if oc == "4" else "legacy"
            modes = ("clean", "upgrade") if baseline.get(var) is not None else ("clean",)
            for mode in modes:
                pulse(con)
                ensure(
                    con.execute(
                        "UPDATE release_candidates SET lease_until=now()+interval '10 minutes' WHERE id=%s AND claim=%s AND coalesce(background,state)='running'",
                        (cid, claim),
                    ).rowcount,
                    "lease expired",
                )
                report, images = invoke(
                    oc,
                    slug,
                    blobs[var],
                    baseline[var] if mode == "upgrade" else None,
                    profile=prof,
                )
                print(slug, prof, oc, mode, report["passed"], flush=True)
                summary["runs"].append(report)
                ensure(report["passed"] is True, "shop failed")
                tier = report.get("evidence_tier") or (
                    "verified_deep" if is_deep else "generic_smoke"
                )
                results.append(
                    (
                        cid,
                        var,
                        report["cms"],
                        ".".join(report["php"].split(".")[:2]),
                        "default",
                        mode,
                        img,
                        runner,
                        Jsonb(report),
                        prof,
                        tier,
                        report.get("network_isolation", "unverified"),
                        int(report.get("ocmod_not_found_count", 0)),
                        Jsonb(report.get("leftover_tables", [])),
                        report.get("latency_ratio"),
                        Jsonb(report.get("outbound_attempts", [])),
                    )
                )
                if mode == "clean":
                    for name, data in images.items():
                        screens[f"oc{oc}-{name}"] = data

        summary["draft"] = (
            "## Проверка после обновления\n\n"
            + manifest.get("changelog", "")
            + "\n\nОткройте настройки модуля и проверьте сохранённые значения. "
            + "Проверка выполнена в изолированной офлайн-песочнице RED без доступа к внешней сети."
        )
        ensure(results and all(row[11] == "loopback_only" for row in results), "isolation not proven")
        summary["network_isolation"] = "loopback_only"
        with con.transaction():
            ensure(end_run(con, cid, claim, "review", summary), "stale result")
            con.execute(
                """UPDATE release_inputs SET content=NULL WHERE candidate_id=%s AND
                EXISTS(SELECT FROM release_candidates WHERE id=%s AND background='passed')""",
                (cid, cid),
            )
            for row in results:
                con.execute(
                    """INSERT INTO lab_results(
                        candidate_id,variant,cms_version,php_version,theme,scenario,
                        image_sha,runner_sha,details,lab_profile,evidence_tier,
                        network_isolation,ocmod_not_found_count,leftover_tables,
                        latency_ratio,outbound_attempts
                    ) VALUES (%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s,%s)""",
                    row,
                )
            for name, png in screens.items():
                con.execute(
                    "INSERT INTO lab_screens(candidate_id,name,png) VALUES (%s,%s,%s)",
                    (cid, name, png),
                )
            con.execute(
                """UPDATE release_candidates c SET state='approved',approved_at=now(),automatic_rule=r.id
                FROM effective_release_rule r JOIN modules m ON m.id=r.module_id
                WHERE c.id=%s AND c.module_id=m.id AND c.seller_id=r.seller_id AND m.edit_revision=c.revision
                AND c.state='review' AND r.automatic AND NOT r.paused""",
                (cid,),
            )
    except Exception as exc:
        if isinstance(exc, (subprocess.TimeoutExpired, FileNotFoundError)) or (
            isinstance(exc, subprocess.CalledProcessError)
            and exc.returncode in (75, 255)
        ):
            summary["error"] = "RunnerUnavailable"
            end_run(con, cid, claim, "queued", summary)
            raise
        summary["error"] = type(exc).__name__
        end_run(con, cid, claim, "failed", summary)
        raise
    return True


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--once", action="store_true")
    args = parser.parse_args()
    with psycopg.connect(os.environ["DATABASE_URL"], autocommit=True) as con:
        retry_delay = 10
        while True:
            try:
                once(con)
                retry_delay = 10
            except Exception as exc:
                print(
                    "Lab job failed",
                    type(exc).__name__,
                    file=sys.stderr,
                    flush=True,
                )
                if args.once or con.closed:
                    sys.exit(1)
                # A full disk, unavailable SSH or low memory must not cause a retry storm.
                retry_delay = min(retry_delay * 2, 900)
            if args.once:
                break
            time.sleep(retry_delay)
