"""One isolated collection pass. No persisted bodies, cookies or IMAP changes."""
import base64
import concurrent.futures
import datetime as dt
import email
import email.policy
import email.utils
import hashlib
import html.parser
import http.client
import imaplib
import ipaddress
import json
import re
import resource
import socket
import ssl
import sys
import urllib.parse as u
import xml.etree.ElementTree as ET

TLS = ssl.create_default_context()
LIMIT = 2_000_000


def approved(url, rules):
    if not url.isascii() or re.search(r'[\s\\<>"()' + "'" + r'\x00-\x1f]', url) or len(url)>1024:
        raise ValueError()
    p = u.urlsplit(url)
    if (p.scheme != 'https' or not p.hostname or p.netloc != p.hostname or
            not re.fullmatch('[a-z0-9.-]+', p.hostname) or '%' in p.path or
            any(x in ('.','..') for x in p.path.split('/'))):
        raise ValueError()
    if not any((p.hostname + (p.path or '/')).startswith(rule.rstrip('/') + '/') for rule in rules):
        raise ValueError()
    # Do not forward tracking IDs, redirects or authentication parameters.
    query = [(k,v) for k,v in u.parse_qsl(p.query) if k in ('id','post','p') and v.isdecimal()]
    return u.urlunsplit(p._replace(query=u.urlencode(query), fragment=''))


def public(host,port):
    ips = [ipaddress.ip_address(x[4][0]) for x in socket.getaddrinfo(host,port,type=socket.SOCK_STREAM)]
    if not ips or any(not ip.is_global or ip.is_multicast or getattr(ip,'ipv4_mapped',None) for ip in ips):
        raise ValueError()
    return str(min(ips,key=lambda ip:ip.version))


class Pinned(http.client.HTTPSConnection):
    def connect(self):
        raw = socket.create_connection((public(self.host,443),443),timeout=7)
        self.sock = TLS.wrap_socket(raw,server_hostname=self.host)


def fetch(url, rules, payload=None, key=None):
    for _ in range(4):
        if payload is None:
            url=approved(url,rules)
        p=u.urlsplit(url)
        c=Pinned(p.hostname, timeout=7)
        try:
            headers={'User-Agent':'MirOpenCart-Newsroom/1.0 (+https://miropencart.ru/)'}
            if key:
                headers.update({'Authorization':'Api-Key '+key,'Content-Type':'application/json'})
            c.request('POST' if payload else 'GET',u.urlunsplit(('','',p.path,p.query,'')),payload,headers)
            res=c.getresponse()
            if payload is None and res.status in (301,302,303,307,308):
                url=u.urljoin(url,res.getheader('Location'))
                continue
            if res.status!=200 or res.getheader('Content-Encoding','identity')!='identity':
                raise ValueError()
            data=res.read(LIMIT+1)
            if len(data)>LIMIT:
                raise ValueError()
            return url,data
        finally:
            c.close()
    raise ValueError()


def xml(data):
    if b'\0' in data or b'<!' + b'DOCTYPE' in data.upper() or b'<!ENTITY' in data.upper():
        raise ValueError()
    return ET.fromstring(data)


def date(s):
    try:
        d=dt.datetime.fromisoformat(s)
    except ValueError:
        d=email.utils.parsedate_to_datetime(s)
    return d.date().isoformat()


class Article(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.skip=0
        self.title=[]
        self.refs=[]
        self.body=0
        self.paragraphs=[]
        self.in_p=False
        self.text=[]
        self.inside=False
        self.published=''
        self.tags={'script','style','nav','footer','form','svg','noscript','aside'}
    def handle_starttag(self,t,attrs):
        a=dict(attrs)
        if t in self.tags:
            self.skip+=1
        if t=='p': self.in_p=True
        if t in ('article','p','main'):
            self.body+=1
        if t=='a' and self.body and not self.skip and a.get('href') and len(self.refs)<100:
            self.refs.append(a['href'])
        if t=='time'  and a.get('itemprop')=='datePublished' and a.get('datetime'):
            self.published=a['datetime']
        if t=='title':
            self.inside=True
        if t=='meta' and (a.get('property')=='article:published_time' or a.get('itemprop')=='datePublished'):
            self.published=a.get('content')
    def handle_endtag(self,t):
        if t=='p': self.in_p=False
        if t in ('article','p','main'):
            self.body=max(0,self.body-1)
        if t in self.tags:
            self.skip=max(0,self.skip-1)
        if t=='title':
            self.inside=False
    def handle_data(self,s):
        if not self.skip:
            (self.title if self.inside else self.text).append(s)
            if self.in_p: self.paragraphs.append(s)


def plain(parts):
    return ' '.join(' '.join(parts).split())


def feed(url, rules):
    url,data=fetch(url,rules)
    root=xml(data)
    nodes=root.findall('.//{*}entry')+root.findall('.//{*}item')
    if not nodes:
        raise ValueError()
    for node in nodes[:30]:
        try:
            link=next((a for a in node.findall('{*}link') if a.get('rel','alternate')=='alternate'),None)
            ref=(link.get('href') or link.text) if link is not None else node.findtext('{*}id')
            if not ref:
                continue
            if ref.startswith('http://php.net/releases/'):
                ref=ref.replace('http://php.net/','https://www.php.net/')
            dest=approved(u.urljoin(url,ref),rules)
            if dest==url:
                continue
            published=next(node.findtext('{*}'+k) for k in ('published','pubDate','updated') if node.findtext('{*}'+k))
            yield dest,date(published),node.findtext('{*}title') or ''
        except (ValueError,TypeError,StopIteration,OverflowError):
            continue


def mailbox(c,password):
    host=c['host']
    if host not in ('mail.master83.ru','imap.yandex.ru','imap.mail.ru'):
        raise ValueError()
    with imaplib.IMAP4_SSL(host,993,ssl_context=TLS,timeout=10) as m:
        m.login('newsroom@miropencart.ru',password)
        if m.select('INBOX',readonly=True)[0]!='OK':
            raise ValueError()
        status,ids=m.uid('search',None,'SINCE',(dt.date.today()-dt.timedelta(days=7)).strftime('%d-%b-%Y'))
        if status!='OK':
            raise ValueError()
        for uid in reversed(ids[0].split()[-15:]):
            status,parts=m.uid('fetch',uid,'(BODY.PEEK[]<0.262144>)')
            if status!='OK' or not isinstance(parts[0],tuple):
                continue
            msg=email.message_from_bytes(parts[0][1],policy=email.policy.default)
            if len(msg.get_all('from',[]))!=1 or email.utils.parseaddr(str(msg['From']))[1].lower() not in c['senders'].lower().split():
                continue
            part=msg.get_body(preferencelist=('plain','html'))
            if part:
                for link in re.findall(r'https://[^\s<>"\']+',part.get_content())[:20]:
                    yield link.rstrip(').,;'),'', ''


def yandex(c,key):
    body=dict(query=dict(searchType='SEARCH_TYPE_RU',queryText=c['query']),folderId=c['folder'],responseFormat='FORMAT_XML')
    _,data=fetch('https://searchapi.api.cloud.yandex.net/v2/web/search',[],json.dumps(body).encode(),key)
    for node in xml(base64.b64decode(json.loads(data)['rawData'])).findall('.//doc/url'):
        yield node.text,'',''


def official_release(url, day):
    patterns = {
        'php': r'https://www[.]php[.]net/releases/([0-9]+_[0-9]+_[0-9]+)[.]php',
        'opencart': r'https://github[.]com/opencart/opencart/releases/tag/v?([0-9]+(?:[.][0-9]+){2,3})',
        'ocstore': r'https://github[.]com/ocStore/ocStore/releases/tag/v?([0-9]+(?:[.][0-9]+){2,3})',
    }
    for product, pattern in patterns.items():
        match = re.fullmatch(pattern, url)
        if match:
            return dict(product=product, version=match[1].replace('_','.'),url=url,published=day)


def collect(cfg):
    c=cfg['config']
    rules=c['rules'].split()
    cutoff=(dt.date.fromisoformat(cfg['today'])-dt.timedelta(days=c['days'])).isoformat()
    recent=lambda d: cutoff<=d<=cfg['today']
    warnings=[]
    found={}
    releases={}
    jobs=[('RSS '+u.urlsplit(url).netloc,feed(url,rules)) for url in c['feeds'].split()]
    if c['mail']:
        jobs.insert(0,('IMAP',mailbox(c,cfg['password'])))
    if c['yandex']:
        jobs.append(('Яндекс',yandex(c,cfg['key'])))
    jobs.append(('EasyTokens',[(x,'','') for x in cfg['web']]))
    jobs.append(('Редактор',[(x,'','') for x in c['links'].split()]))
    def load(job):
        channel,rows=job
        try:
            return channel,list(rows)
        except Exception:
            return channel,None
    with concurrent.futures.ThreadPoolExecutor(5) as pool:
        batches=list(pool.map(load,jobs))
    for channel,rows in batches:
        if rows is None:
            warnings.append(channel)
            continue
        try:
            for url,d,t in rows:
                try:
                    url=approved(url,rules)
                except (ValueError,AttributeError):
                    continue
                if d and recent(d) and channel in ('RSS github.com','RSS www.php.net'):
                    release=official_release(url,d)
                    if release:
                        releases[url]=release
                if (not d or recent(d)) and url not in cfg['exclude']:
                    found.setdefault(url,(channel,d,t))
        except Exception:
            warnings.append(channel)
    def read(entry):
        url,(channel,d,t)=entry
        try:
            url,raw=fetch(url,rules)
            page=Article()
            markup=raw.decode('utf-8')
            page.feed(markup)
            if not page.published:
                match=re.search(r'"datePublished"\s*:\s*"(\d{4}-\d{2}-\d{2})[T "]',markup)
                if match:
                    page.published=match.group(1)
            text=plain(page.paragraphs)
            if len(text)<350:
                text=plain(page.text)
            d=date(page.published) if page.published else d
            title=plain([t] if t else page.title)
            if recent(d) and title and len(text)>200 and url not in cfg['exclude']:
                refs=[]
                if c.get('follow'):
                    for href in page.refs:
                        try:
                            ref=approved(u.urljoin(url,href),rules)
                            if u.urlsplit(ref).hostname!=u.urlsplit(url).hostname and u.urlsplit(ref).path.strip('/') and ref not in refs:
                                refs.append(ref)
                        except ValueError:
                            continue
                        if len(refs)==4:
                            break
                return dict(refs=refs,channel=channel,url=url,title=title[:180],date=d,text=text[:7000],sha256=hashlib.sha256(text[:7000].encode()).hexdigest())
        except Exception:
            return False
    # Round-robin across publishers so a busy feed cannot crowd out releases.
    publishers={}
    for entry in sorted(found.items(),key=lambda x:x[1][1] or cfg['today'],reverse=True):
        publishers.setdefault(u.urlsplit(entry[0]).hostname,[]).append(entry)
    ranked=[group[i] for i in range(20) for group in publishers.values() if len(group)>i][:20]
    articles={}
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        for item in pool.map(read,ranked):
            if item:
                articles[item['url']]=item
            elif item is False:
                warnings.append('страница')
    return dict(releases=list(releases.values()),items=list(articles.values())[:16],warnings=sorted(set(warnings)),links=len(found))


if __name__=='__main__':
    resource.setrlimit(resource.RLIMIT_AS,(512<<20,512<<20))
    resource.setrlimit(resource.RLIMIT_CPU,(10,12))
    json.dump(collect(json.load(sys.stdin)),sys.stdout)
