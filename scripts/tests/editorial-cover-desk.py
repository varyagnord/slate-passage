"""Offline Playwright regression test for the draft's cover controls."""
import os
from pathlib import Path
from urllib.parse import parse_qs
from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[2]
js = (root / "crates/templates/static/js/blog-desk.js").read_text()
start = js.index("(() => {\n  const button=document.getElementById('generate-art');")
art_panel = js[start:js.index("})();", start) + 5]


def check(browser, width, choice):
    page = browser.new_page(viewport={"width": width, "height": 750})
    errors = []
    page.on("pageerror", lambda error: errors.append(str(error)))
    base = "/media/images/a.avif" if choice in ("selected", "alternate") else ""
    current = "manual" if choice == "manual" else base
    new = "/media/images/b.avif" if choice != "alternate" else None
    alternative = choice in ("manual", "alternate")
    dom = f"""<form data-blog-draft="test">
      <input name="cover" value="{current}">
      <input type="hidden" name="initial_cover" value="{base}">
      <button type="button" id="generate-art"></button>
      <p id="art-state"></p><img id="art-result" hidden>
      <button type="button" id="apply-art" hidden></button>
      <details id="edit-art" hidden></details>
      <button id="edit-run" type="button"></button>
      <input id="edit-instruction" value="Сделай светлее">
      <input id="edit-quality" value="high"></form>"""
    requests = []

    def respond(route):
        req = route.request
        if "/admin/blog/art/" in req.url:
            requests.append(parse_qs(req.post_data or ""))
            return route.fulfill(json={"phase": "ready", "online": True,
                                       "job": "12345", "attached": new})
        if "/illustrations/" in req.url:
            return route.fulfill(status=204)
        return route.fulfill(body=dom, content_type="text/html; charset=utf-8")

    page.route("**/*", respond)
    page.goto("http://localhost/test")
    page.add_script_tag(content=art_panel)
    page.locator("#art-state").filter(has_text="Обложка").wait_for()
    assert page.locator("[name=cover]").input_value() == (current if alternative else new)
    assert page.locator("#apply-art").is_visible() == alternative
    page.locator("#edit-run").click()
    page.wait_for_function('document.querySelector("#generate-art").disabled===false')
    assert any(req.get("source") == ["12345"] for req in requests)
    assert not errors, errors
    page.close()


if __name__ == "__main__":
    with sync_playwright() as pw:
        browser = pw.chromium.launch(executable_path=os.environ.get("CHROMIUM"))
        try:
            for width in (390, 1440):
                for choice in ("empty", "manual", "selected", "alternate"):
                    check(browser, width, choice)
                    print(width, choice, "ok")
        finally:
            browser.close()
