"""Read-only acceptance check for the first ten articles, from a fixture or the public feed."""
from datetime import datetime, timezone, timedelta
from email.utils import parsedate_to_datetime
from pathlib import Path
import sys
import xml.etree.ElementTree as ET
import urllib.request
import subprocess

origin='https://miropencart.ru'
root=Path(__file__).resolve().parents[1]
def fetch(url):
    with urllib.request.urlopen(url,timeout=25) as response:
        assert response.status==200 and response.url==url, url
        return response.read(),response.headers.get_content_type()

if not __debug__:
    sys.exit('Requires assertions')
live=len(sys.argv)==1
raw=fetch(origin+'/news/dzen.xml')[0] if live else Path(sys.argv[1]).read_bytes()
items=ET.fromstring(raw).findall('./channel/item')
assert len(items)==10
for key in ('guid','title','link'):
    assert len({item.findtext(key) for item in items})==len(items)
now=datetime.now(timezone.utc)
for item in items:
    link=item.findtext('link')
    assert link.startswith(origin+'/blog/') and '?' not in link
    assert {node.text for node in item.findall('category')}=={'native-draft','format-article'}
    assert now-timedelta(days=30)<=parsedate_to_datetime(item.findtext('pubDate'))<=now+timedelta(minutes=1)
    cover=item.find('enclosure')
    url=cover.attrib['url']
    assert url.startswith(origin+'/static/editorial/') and '..' not in url
    html=item.findtext('{http://purl.org/rss/1.0/modules/content/}encoded')
    assert len(html)>1000 and html.count(url)==1 and '<figure>' in html and '<h2>' in html
    path=root/'crates/templates'/url[len(origin)+1:]
    assert cover.attrib['type']=='image/avif' and int(cover.attrib['length'])==path.stat().st_size
    assert subprocess.check_output(['ffprobe','-v','error','-show_entries','stream=width,height','-of','csv=p=0',path]).strip()==b'1440,810'
    if live:
        body,mime=fetch(url)
        assert mime=='image/avif' and body==path.read_bytes()
        page=fetch(link)[0].decode()
        assert item.findtext('title') in page and path.name in page
    print(link.split('/')[-1],len(html),path.stat().st_size)
