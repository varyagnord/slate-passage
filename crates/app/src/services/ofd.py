"""Read only. Never return customer or cashier details to the caller."""
import datetime
import http.client
import json
import re
import sys
import uuid
from pathlib import Path
from urllib.parse import unquote, urlencode


def secret(name):
    value = Path("/run/secrets/miro-ofd-" + name).read_text().strip()
    if not re.fullmatch(r"[!-~]{1,2048}", value):
        raise ValueError()
    return value


def request(path):
    conn = http.client.HTTPSConnection("ofd-api.kontur.ru", timeout=10)
    try:
        conn.request("GET", path, headers={"X-Kontur-Ofd-ApiKey": secret("key"),
                                           "Authorization": "auth.sid " + secret("sid")})
        response = conn.getresponse()
        if response.status != 200:
            raise ValueError()
        return json.loads(response.read(4 << 20))
    finally:
        conn.close()


def collect(org, rn, start, end, get=request):
    if not re.fullmatch("[0-9]{16}", rn):
        raise ValueError()
    base = f"/v2/organizations/{uuid.UUID(org)}/cashboxes/{rn}/documents/by-period?"
    params = dict(dateFrom=start, dateTo=end, limit=100, types="receipt")
    result, seen = {}, set()
    for _ in range(50):
        page = get(base + urlencode(params))
        docs = page["documents"]
        token = unquote(page["nextOffset"] or "")
        if not isinstance(docs, list) or len(docs) > 100 or len(token) > 2048:
            raise ValueError()
        if not docs and token == params.get("offset", ""):
            return list(result.values())
        if not token or token in seen:
            raise ValueError()
        seen.add(token)
        params["offset"] = token
        for doc in docs:
            r = doc["receipt"]
            if r["kktRegId"].strip() != rn or r["userInn"].strip() != "2900000310":
                raise ValueError()
            values = [str(r[key]).strip() for key in ("fiscalDriveNumber", "fiscalDocumentNumber",
                      "fiscalSign", "totalSum", "operationType")]
            if not all(re.fullmatch("[0-9]{1,18}", x) for x in values):
                raise ValueError()
            identity = tuple(values[:2])
            row = dict(zip(("fn","fd","fp","amount","op"), values))
            if result.setdefault(identity, row) != row:
                raise ValueError()
    raise ValueError()


if __name__ == "__main__":
    now = datetime.datetime.now(datetime.timezone(datetime.timedelta(hours=3))).replace(microsecond=0, tzinfo=None)
    print(json.dumps(collect(secret("org"), sys.argv[1], (now-datetime.timedelta(days=3)).isoformat(), now.isoformat())))
