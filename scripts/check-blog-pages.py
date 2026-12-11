#!/usr/bin/env python3
"""Check published blog routes (including translations) through their normal HTTP entry point."""
import argparse
from html.parser import HTMLParser
from urllib.parse import urlsplit
from urllib.request import urlopen
import xml.etree.ElementTree as ET


class Head(HTMLParser):
    def __init__(self):
        super().__init__()
        self.canonical = None
        self.description = None

    def handle_starttag(self, tag, attrs):
        values = dict(attrs)
        if tag == 'link' and values.get('rel') == 'canonical':
            self.canonical = values.get('href')
        if tag == 'meta' and values.get('name') == 'description':
            self.description = values.get('content')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('origin')
    origin = parser.parse_args().origin.rstrip('/')
    with urlopen(origin + '/sitemap.xml', timeout=15) as response:
        sitemap = ET.parse(response)
    checked = 0
    for node in sitemap.iter('{http://www.sitemaps.org/schemas/sitemap/0.9}loc'):
        url = node.text
        if not url or '/blog/' not in urlsplit(url).path or urlsplit(url).netloc != urlsplit(origin).netloc:
            continue
        with urlopen(url, timeout=15) as response:
            head = Head()
            head.feed(response.read().decode('utf-8'))
            if response.status != 200 or head.canonical != url or not head.description:
                raise RuntimeError(f'Invalid article response or SEO metadata: {url}')
        checked += 1
    print(f'Validated {checked} published article URLs')


if __name__ == '__main__':
    main()
