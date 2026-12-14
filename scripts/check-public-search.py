#!/usr/bin/env python3
"""Read-only public search checks for an isolated container, SPB, or a canary."""
import argparse
import http.client
import json
import re
import xml.etree.ElementTree as ET
from html.parser import HTMLParser
from urllib.parse import urlsplit


class Page(HTMLParser):
    def __init__(self, content):
        super().__init__()
        self.links = []
        self.meta = {}
        self.schema = []
        self.microdata = []
        self.structured = False
        self.feed(content)

    def handle_starttag(self, name, attrs):
        values = dict(attrs)
        if "itemtype" in values or "itemprop" in values:
            self.microdata.append(values)
        if name == "link":
            self.links.append(values)
        if name == "meta":
            self.meta[values.get("name", values.get("property"))] = values.get("content")
        if name == "script" and values.get("type") == "application/ld+json":
            self.structured = True

    def handle_endtag(self, name):
        if name == "script":
            self.structured = False

    def handle_data(self, data):
        if self.structured:
            self.schema.append(json.loads(data))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--market", default="https://miropencart.ru")
    parser.add_argument("--docs", default="https://docs.miropencart.ru")
    parser.add_argument("--connect", help="Connect to this host:port while sending the configured Host")
    parser.add_argument("--alice", action="store_true", help="Check an enabled test skill")
    parser.add_argument("--watch", action="store_true", help="Require a verified module video")
    parser.add_argument("--quarantined", action="append", default=[],
                        help="Require a module without an approved release to be unavailable")
    args = parser.parse_args()
    market, docs = urlsplit(args.market), urlsplit(args.docs)

    def request(origin, path, status=200, method="GET", headers=None, body=None):
        cls = http.client.HTTPConnection if args.connect or origin.scheme == "http" else http.client.HTTPSConnection
        conn = cls(args.connect or origin.netloc, timeout=7)
        try:
            conn.request(method, path, body=body, headers={"Host": origin.netloc, **(headers or {})})
            resp = conn.getresponse()
            content = resp.read()
            assert resp.status == status, (path, resp.status, status, content[:300])
            return {key.lower(): value for key, value in resp.getheaders()}, content
        finally:
            conn.close()

    def html(origin, path, status=200):
        _, data = request(origin, path, status)
        return Page(data.decode())

    slugs = ["easychat-opencart", "google-indexing-api", "indexnow", "sapsan", "strizh", "tbank-acquiring"]
    assert set(args.quarantined) <= set(slugs)
    for slug in slugs:
        path = f"/module/{slug}"
        page = html(market,path)
        item = next(data for data in page.schema if "SoftwareApplication" in data.get("@type", []))
        assert "Product" in item["@type"] and item["name"] and item["sku"], slug
        if slug in args.quarantined:
            assert not item["softwareVersion"] and item["offers"]["availability"] == "https://schema.org/OutOfStock", slug
        else:
            assert item["softwareVersion"], slug
        assert any(node.get("itemtype") == "https://schema.org/SoftwareApplication" and
                   node.get("itemid") == item["@id"] for node in page.microdata), slug
        if offer := item.get("offers"):
            assert any(node.get("itemid") == offer["@id"] for node in page.microdata), slug
            assert [node["content"] for node in page.microdata if node.get("itemprop") == "price"] == [offer["price"]], slug
            assert not any(node.get("itemprop") == "availability" for node in page.microdata), slug
        assert item["description"] == page.meta["description"] == page.meta["og:description"], slug
        assert item["url"] == page.meta["og:url"] == args.market + path, slug
        assert page.meta["twitter:card"] == "summary_large_image", slug
        assert page.meta["twitter:image"].endswith(".jpg"), slug
        assert "aggregateRating" not in item or item["aggregateRating"]["reviewCount"] > 0
        if slug == "easychat-opencart":
            assert item["offers"]["price"] == "0.00"
        if slug == "tbank-acquiring":
            assert item["offers"]["priceCurrency"] == "RUB"
            if "priceSpecification" in item["offers"]:
                assert float(item["offers"]["price"]) < float(item["offers"]["priceSpecification"]["price"])

    _, data = request(market, "/sitemap.xml")
    urls = {node.text for node in ET.fromstring(data).findall(".//{*}loc")}
    if ET.fromstring(data).tag.endswith("}sitemapindex"):
        modules = "/sitemaps/modules.xml"
        assert args.market + modules in urls
        _, data = request(market, modules)
        urls = {node.text for node in ET.fromstring(data).findall(".//{*}loc")}
    assert args.market + "/module/tbank-acquiring" in urls
    assert all("/admin" not in url and "/account" not in url and "/api/" not in url for url in urls)
    if args.watch:
        watch = next(value for value in urls if "/module/tbank-acquiring/reviews/video-" in value)
        assert any(data.get("@type") == "VideoObject" and data["uploadDate"]
                   for data in html(market,urlsplit(watch).path).schema)

    for host, path in [(market, "/sitemap.xml"), (market, "/news/rss.xml"), (docs, "/sitemap.xml")]:
        headers, body = request(host, path)
        assert headers["etag"].startswith('W/"')
        assert "public" in headers["cache-control"] and "cookie" not in headers.get("vary", "").lower()
        assert "set-cookie" not in headers
        assert ET.fromstring(body) is not None
        for encoding in ("gzip", "br", "zstd"):
            options = {"Accept-Encoding": encoding}
            compressed, _ = request(host, path, headers=options)
            assert compressed["etag"] == headers["etag"]
            repeated, content = request(host, path, 304, headers={**options, "If-None-Match": headers["etag"]})
            assert not content and repeated["etag"] == headers["etag"]
        head, content = request(host, path, method="HEAD")
        assert not content and head["etag"] == headers["etag"]

    redirected, _ = request(market, "/en/news/rss.xml", 308)
    assert redirected["location"] == "/news/rss.xml"
    assert html(market, "/catalog?q=bank").meta["robots"].startswith("noindex")
    assert html(market, "/catalog/does-not-exist",404).meta["robots"].startswith("noindex")
    assert html(docs, "/tbank-acquiring/does-not-exist",404).meta["robots"].startswith("noindex")
    if args.alice:
        def voice(command, memory=None):
            body = json.dumps({"version":"1.0", "session":{"new":memory is None},
                               "request":{"command":command}, "state":{"session":memory or {}}}).encode()
            _, content = request(market,"/webhooks/yandex-alice",method="POST",
                                 headers={"Content-Type": "application/json"},body=body)
            return json.loads(content)
        welcome = voice("")
        assert "OpenCart" in welcome["response"]["text"]
        module = voice("найди эквайринг Т-Банка")
        assert any("/module/tbank-acquiring" in button.get("url","")
                   for button in module["response"]["buttons"]), module
        price = voice("какая цена", {"module":"tbank-acquiring"})
        assert any("/module/tbank-acquiring" in button.get("url","")
                   for button in price["response"]["buttons"]), price
        assert re.search(r"PHP \d", price["response"]["text"]), price
        compare = voice("сравни indexnow и google indexing api")
        assert {urlsplit(button["url"]).path for button in compare["response"]["buttons"]} == {
            "/module/indexnow", "/module/google-indexing-api"}, compare
        setup = voice("как установить", {"module":"tbank-acquiring"})
        assert any(args.docs in button.get("url","") for button in setup["response"]["buttons"]), setup
    print("Public cards, sitemap, RSS, conditional requests, errors and requested skill checks passed.")


if __name__ == "__main__":
    main()
