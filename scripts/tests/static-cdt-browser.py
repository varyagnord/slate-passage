"""Fresh Chromium profile. Only public, immutable files on the supplied origin."""
import json
import os
from pathlib import Path
import sys
from playwright.sync_api import sync_playwright

assets = json.loads((Path(sys.argv[1]) / ".asset-manifest.json").read_text())
with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.getenv("CHROMIUM"))
    page = browser.new_page()
    page.goto(sys.argv[2].rstrip("/") + "/robots.txt")
    for key in ["js/symbols.min.js", "js/symbols-en.min.js",
                "image-editor/avif_enc.wasm", "image-editor/avif-mt.wasm"]:
        url = assets["/static/" + key]
        status, codec, sha = page.evaluate("""async url => {
          const r = await fetch(url);
          const digest = await crypto.subtle.digest('SHA-256', await r.arrayBuffer());
          const hex = Array.from(new Uint8Array(digest), x => x.toString(16).padStart(2, '0')).join('');
          return [r.status, r.headers.get('content-encoding'), hex.slice(0, 24)];
        }""", url)
        print(key, status, codec, sha)
        assert status == 200 and sha == url.split("/")[3]
        if key in ("js/symbols-en.min.js", "image-editor/avif-mt.wasm"):
            assert codec in ("dcb", "dcz")
        page.wait_for_timeout(500)
    browser.close()
