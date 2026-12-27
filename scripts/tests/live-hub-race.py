"""Offline regression for late HTTP snapshots racing WebSocket import events."""
import os
from playwright.sync_api import sync_playwright

with sync_playwright() as pw:
    browser = pw.chromium.launch(executable_path=os.getenv("CHROMIUM"))
    page = browser.new_page()
    errors = []
    page.on("pageerror", lambda exc: errors.append(str(exc)))
    page.route("**/*", lambda r: r.fulfill(content_type="text/html", body="""
      <body data-user-signed-in="1"><div hidden data-import-live-banner>
      <span data-import-live-title></span><button data-import-live-cancel></button></div></body>"""))
    page.goto("http://localhost/")
    page.evaluate("""() => {
      window.WebSocket = class { constructor(){ window.ws = this } close(){} };
      window.pending = [];
      window.fetch = (url, opts) => new Promise(resolve => pending.push({
        signal: opts.signal, reply: () => resolve({status:200, ok:true,
          json:async () => ({active:{queued:9,percent:10,batch:'old'}})})
      }));
      window.emit = type => ws.onmessage({data:JSON.stringify({
        type,queued:2,total:10,processed:8,percent:80,batch:'fresh'
      })});
    }""")
    page.add_script_tag(path="crates/templates/static/js/live-hub.js")
    page.evaluate("ws.onopen(); emit('import_progress'); pending[0].reply()")
    assert page.evaluate("pending[0].signal.aborted")
    assert "80%" in page.locator("[data-import-live-title]").inner_text()
    page.evaluate("ws.onclose(); dispatchEvent(new Event('online'))")
    assert page.evaluate("pending.length") == 2
    page.evaluate("emit('import_finished'); pending[1].reply()")
    assert page.evaluate("pending[1].signal.aborted")
    assert page.locator("[data-import-live-banner]").is_hidden()
    assert not errors, errors
    browser.close()
