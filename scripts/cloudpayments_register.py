#!/usr/bin/env python3
"""Normalize one CloudPayments reimbursement. No payment or database writes."""
import argparse
import base64
import csv
from datetime import date, timedelta
from decimal import Decimal
import http.client
import json
import os
from pathlib import Path
import re
import stat
import sys
import tempfile
from uuid import UUID

HEADER = "batch_id,settled_on,transaction_id,order_id,kind,gross_kopecks,fee_kopecks,net_kopecks".split(",")
FIELDS = ("transaction_id", "order_id", "kind", "currency", "gross", "fee", "net")
KINDS = {"payment": "payment", "оплата": "payment", "refund": "refund", "возврат": "refund"}
MAX_ROWS = 10000
MAX_FILE = 32 * 1024 * 1024


class Invalid(Exception):
    """Only non-sensitive diagnostics are allowed."""


def check(ok, error):
    if not ok:
        raise Invalid(error)


def kopecks(raw):
    s = str(raw).strip()
    check(re.fullmatch(r"-?[0-9]{1,13}([.,][0-9]{1,2})?", s), "invalid RUB amount")
    return int(Decimal(s.replace(",", ".")) * 100)


def transaction_id(value):
    s = str(value).strip()
    check(re.fullmatch(r"[1-9][0-9]{0,18}", s) and int(s) < 2**63, "invalid transaction ID")
    return s


def normalize(stream, mapping, delimiter, batch, day, total):
    check(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,79}", batch), "invalid batch ID")
    check(set(mapping) == set(FIELDS) and all(isinstance(s, str) and s for s in mapping.values())
          and len(set(mapping.values())) == len(FIELDS), "invalid header mapping")
    data = csv.reader(stream, delimiter=delimiter, strict=True)
    names = next(data, [])
    check(len(names) == len(set(names)) and set(mapping.values()) <= set(names), "ambiguous or missing header")
    rows = {}
    for fields in data:
        try:
            check(len(fields) == len(names), "unexpected column count")
            raw = dict(zip(names, fields))
            row = {k: raw[col].strip() for k, col in mapping.items()}
            check(row["currency"] == "RUB", "expected RUB")
            tx = transaction_id(row["transaction_id"])
            check(tx not in rows, "duplicate operation")
            check(len(rows) < MAX_ROWS, "too many operations")
            order = str(UUID(row["order_id"]))
            check(order == row["order_id"].lower() and UUID(order).int, "invalid order UUID")
            kind = KINDS.get(row["kind"].casefold())
            check(kind, "unsupported transaction kind")
            gross, fee, net = (kopecks(row[k]) for k in ("gross", "fee", "net"))
            if kind == "payment":
                check(gross > 0 and fee >= 0 and net > 0, "payment signs")
            else:
                check(gross < 0 and net < 0, "refund signs")
            check(gross - fee == net, "gross - fee != net")
            rows[tx] = (batch, day.isoformat(), tx, order, kind, gross, fee, net)
        except (ValueError, Invalid) as e:
            reason = str(e) if isinstance(e, Invalid) else "invalid order UUID"
            raise Invalid(f"line {data.line_num}: {reason}") from None
    check(rows and total > 0 and sum(row[7] for row in rows.values()) == total, "bank credit mismatch")
    return rows


def secret(path):
    with os.fdopen(os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK), "rb") as f:
        info = os.fstat(f.fileno())
        check(stat.S_ISREG(info.st_mode) and not info.st_mode & 0o037 and info.st_uid in (0, os.geteuid()),
              "credential file must be protected")
        s = f.read(4097).rstrip(b"\r\n")
        check(re.fullmatch(rb"[!-~]{8,4096}", s), "invalid credential")
        return s


def fetcher(public, password):
    token = base64.b64encode(public + b":" + password).decode("ascii")

    def get_page(params):
        conn = http.client.HTTPSConnection("api.cloudpayments.ru", timeout=25)
        try:
            conn.request("POST", "/v2/payments/list", json.dumps(params),
                         {"Content-Type": "application/json", "Authorization": "Basic " + token})
            resp = conn.getresponse()
            check(resp.status == 200, f"API HTTP {resp.status}")
            buf = resp.read(MAX_FILE + 1)
            check(len(buf) <= MAX_FILE, "oversized API response")
            return json.loads(buf, parse_float=Decimal)
        finally:
            conn.close()

    return get_page


def verify(rows, public_id, first, last, fetch):
    check(0 <= (last - first).days <= 30, "expected 1 to 31 creation days")
    seen = set()
    for page in range(1, 1001):
        params = dict(PageNumber=page, TimeZone="MSK", Statuses=["Completed"],
                      CreatedDateGte=f"{first}T00:00:00+03:00",
                      CreatedDateLte=f"{last + timedelta(days=1)}T00:00:00+03:00")
        doc = fetch(params)
        check(isinstance(doc, dict) and doc.get("Success") is True, "API rejected request")
        items = doc.get("Model")
        check(isinstance(items, list) and len(items) <= 100, "invalid API page")
        for item in items:
            check(isinstance(item, dict), "invalid API transaction")
            tx = transaction_id(item.get("TransactionId"))
            check(tx not in seen, "API pagination changed or duplicate ID")
            seen.add(tx)
            if tx not in rows:
                continue
            _, _, _, order, kind, gross, _, net = rows[tx]
            check(item.get("PublicId") == public_id and item.get("TestMode") is False
                  and item.get("Status") == "Completed" and item.get("Currency") == "RUB"
                  and item.get("PaymentCurrency", "RUB") == "RUB", "terminal, mode, status or currency mismatch")
            check(str(item.get("InvoiceId")).lower() == order and abs(kopecks(item.get("Amount"))) == abs(gross),
                  "API order or amount mismatch")
            # Numeric Type is not a documented notification OperationType.
            if item.get("OperationType") is not None:
                check(str(item["OperationType"]).casefold() == kind, "API operation kind mismatch")
            original = item.get("OriginalTransactionId")
            if kind == "refund":
                check(transaction_id(original) != tx, "invalid refund reference")
            else:
                check(original is None, "unexpected parent operation")
            if item.get("PayoutAmount") is not None:
                check(abs(kopecks(item["PayoutAmount"])) == abs(net), "API payout mismatch")
        if len(items) < 100:
            check(rows.keys() <= seen, "missing transactions in API interval")
            return
    raise Invalid("API pagination limit exceeded")


def save(rows, dest):
    # Publish only a complete file. Never replace a prior batch or follow a destination symlink.
    with tempfile.NamedTemporaryFile(dir=dest.parent, mode="w", encoding="utf-8", newline="") as out:
        writer = csv.writer(out, lineterminator="\n")
        writer.writerow(HEADER)
        writer.writerows(rows[tx] for tx in sorted(rows, key=int))
        out.flush()
        os.fsync(out.fileno())
        os.link(out.name, dest)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("destination", type=Path)
    parser.add_argument("--batch", required=True, help="external payout reference, ASCII")
    parser.add_argument("--day", required=True, type=date.fromisoformat, help="bank posting day YYYY-MM-DD")
    parser.add_argument("--credit-rub", required=True, help="independent bank total, rubles")
    parser.add_argument("--mapping", type=Path)
    parser.add_argument("--delimiter", default=";", choices=[",", ";", "\t"])
    parser.add_argument("--encoding", default="utf-8-sig", choices=["utf-8-sig", "cp1251"])
    parser.add_argument("--created-from", type=date.fromisoformat)
    parser.add_argument("--created-to", type=date.fromisoformat)
    parser.add_argument("--public-id-file", type=Path)
    parser.add_argument("--secret-file", type=Path)
    parser.add_argument("--offline", action="store_true", help="explicitly skip independent API checks")
    args = parser.parse_args()
    api = [args.created_from, args.created_to, args.public_id_file, args.secret_file]
    check((args.offline and not any(api)) or (not args.offline and all(api)),
          "provide all API arguments or explicitly use --offline")
    mapping = {k: k for k in FIELDS}
    if args.mapping:
        mapping = json.loads(args.mapping.read_text(encoding="utf-8"))
        check(isinstance(mapping, dict), "bad mapping")
    check(args.source.is_file() and args.source.stat().st_size <= MAX_FILE, "invalid register size")
    with args.source.open(encoding=args.encoding, newline="") as f:
        rows = normalize(f, mapping, args.delimiter, args.batch, args.day, kopecks(args.credit_rub))
    if not args.offline:
        public = secret(args.public_id_file)
        check(b":" not in public, "invalid terminal ID")
        verify(rows, public.decode("ascii"), args.created_from, args.created_to,
               fetcher(public, secret(args.secret_file)))
    save(rows, args.destination)
    print(f"OK rows={len(rows)} API={'skipped' if args.offline else 'verified'}")


if __name__ == "__main__":
    try:
        main()
    except Invalid as exc:
        sys.exit(f"Rejected: {exc}")
    except (OSError, ValueError, csv.Error, http.client.HTTPException, OverflowError, RecursionError) as exc:
        sys.exit(f"Import failed: {type(exc).__name__}")
