"""Offline API contract tests. No credentials or connections."""
from runpy import run_path
from urllib.parse import parse_qs,urlsplit

collect = run_path("crates/app/src/services/ofd.py")["collect"]
org = "12345678-4321-4321-8321-000000000000"
rn = "0123456789012345"
sample = dict(kktRegId=rn + " ", userInn="2900000310", fiscalDriveNumber="1234567890123456",
              fiscalDocumentNumber=124,fiscalSign=12345,operationType=2,totalSum=1000,clientEmail="private")

def pages(uri):
    query = parse_qs(urlsplit(uri).query)
    if "offset" not in query:
        return {"documents":[{"receipt":sample}], "nextOffset":"abc%3D"}
    assert query["offset"] == ["abc="]
    return {"documents":[], "nextOffset":"abc%3D"}

rows = collect(org,rn,"start","end",pages)
assert rows == [dict(fn="1234567890123456",fd="124",fp="12345",op="2",amount="1000")]
for changes in [{"userInn":"0000000000"},{"kktRegId":"another"},{"totalSum":-1},{}]:
    try:
        collect(org,rn,"start","end",lambda _:dict(documents=[{"receipt":dict(sample, **changes)}],nextOffset="abc"))
    except ValueError:
        continue
    raise AssertionError("foreign, invalid or cyclic response")
print("PASS OFD pagination, cashier/customer privacy, organization, RN and loop guards")
