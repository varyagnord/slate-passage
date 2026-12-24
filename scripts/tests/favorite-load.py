"""Loopback-only smoke test. Requires a local fixture with published modules."""
import concurrent.futures
import json
import os
import time
import urllib.request

origin = f"http://localhost:{int(os.environ['FIXTURE_PORT'])}"
payload = json.dumps({"op": "list", "slugs": ["tbank-acquiring", "turbocache-avif-pro"]}).encode()


def request(_):
    start = time.monotonic()
    req = urllib.request.Request(
        origin + "/api/favorites", data=payload,
        headers={"Content-Type": "application/json", "Origin": origin},
    )
    with urllib.request.urlopen(req, timeout=10) as response:
        if response.status != 200 or b'tbank-acquiring' not in response.read():
            raise ValueError("Check fixture products")
    return (time.monotonic() - start) * 1000


with concurrent.futures.ThreadPoolExecutor(8) as pool:
    start = time.monotonic()
    times = sorted(pool.map(request, range(300)))
    print("requests/s", round(300 / (time.monotonic() - start), 1),
          "p50/p95/p99 (ms)", times[149], times[284], times[296])
