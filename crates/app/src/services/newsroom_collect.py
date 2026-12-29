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
import zlib

TLS = ssl.create_default_context()
LIMIT = 2_000_000
CHUNK_SIZE = 16_384

STOP_WORDS = {
    'и', 'в', 'во', 'не', 'что', 'он', 'на', 'я', 'с', 'со', 'как', 'а', 'то', 'все',
    'она', 'так', 'его', 'но', 'да', 'ты', 'к', 'у', 'же', 'вы', 'за', 'бы', 'по',
    'только', 'ее', 'мне', 'было', 'вот', 'от', 'меня', 'еще', 'нет', 'о', 'из',
    'ему', 'теперь', 'когда', 'даже', 'ну', 'вдруг', 'ли', 'если', 'уже', 'или',
    'ни', 'быть', 'был', 'него', 'до', 'вас', 'нибудь', 'опять', 'уж', 'вам', 'ведь',
    'там', 'потом', 'себя', 'ничего', 'ей', 'может', 'они', 'тут', 'где', 'есть',
    'надо', 'ней', 'для', 'мы', 'тебя', 'их', 'чем', 'была', 'сам', 'чтоб', 'без',
    'будто', 'чего', 'раз', 'тоже', 'себе', 'под', 'будет', 'ж', 'тогда', 'кто',
    'этот', 'того', 'потому', 'этого', 'какой', 'совсем', 'ним', 'здесь', 'этом',
    'один', 'почти', 'мой', 'тем', 'чтобы', 'нее', 'сейчас', 'были', 'куда', 'зачем',
    'всех', 'никогда', 'можно', 'при', 'наконец', 'два', 'об', 'другой', 'хоть',
    'после', 'над', 'больше', 'тот', 'через', 'эти', 'нас', 'про', 'всего', 'них',
    'какая', 'много', 'разве', 'три', 'эту', 'моя', 'впрочем', 'хорошо', 'свою',
    'этой', 'перед', 'иногда', 'лучше', 'чуть', 'том', 'нельзя', 'такой', 'им',
    'более', 'всегда', 'конечно', 'всю', 'между', 'при', 'как', 'для', 'это', 'при',
    'году', 'года', 'россии', 'рф', 'новый', 'новые', 'новых', 'стали', 'будут',
    'рынка', 'рынок', 'компании', 'бизнеса', 'бизнес', 'онлайн', 'интернет', 'сайта',
    'the', 'and', 'for', 'with', 'from', 'that', 'this', 'are', 'was', 'has', 'have',
    'new', 'release', 'version', 'update', 'news', 'com', 'org', 'net', 'www',
}

ANCHOR_TOKENS = {
    'opencart', 'ocstore', 'php', 'честн', 'маркир', 'wildb', 'ozon', 'яндек',
    'сдэк', 'cdek', 'юкасс', 'yookas', '54-фз', 'ккт', 'фнс', 'ндс', 'усн',
    'цб', 'сбп', 'авито', 'мегам', 'почт', 'боксб', 'dzen', 'дзен', 'вконт',
    'телегр', 'mysql', 'maria', 'nginx', 'redis', 'сео', 'seo', 'индек',
}


def approved(url, rules):
    if not url.isascii() or re.search(r'[\s\\<>"()' + "'" + r'\x00-\x1f]', url) or len(url) > 1024:
        raise ValueError()
    p = u.urlsplit(url)
    if (
        p.scheme != 'https'
        or not p.hostname
        or p.netloc != p.hostname
        or not re.fullmatch('[a-z0-9.-]+', p.hostname)
        or '%' in p.path
        or any(x in ('.', '..') for x in p.path.split('/'))
    ):
        raise ValueError()
    if not any((p.hostname + (p.path or '/')).startswith(rule.rstrip('/') + '/') for rule in rules):
        raise ValueError()
    # Do not forward tracking IDs, redirects or authentication parameters.
    query = [
        (k, v)
        for k, v in u.parse_qsl(p.query)
        if (k in ('id', 'post', 'p') and v.isdecimal()) or (k == 'fl' and v in ('ru', 'en'))
    ]
    return u.urlunsplit(p._replace(query=u.urlencode(query), fragment=''))


def public(host, port):
    ips = [ipaddress.ip_address(x[4][0]) for x in socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)]
    if not ips or any(not ip.is_global or ip.is_multicast or getattr(ip, 'ipv4_mapped', None) for ip in ips):
        raise ValueError()
    return str(min(ips, key=lambda ip: ip.version))


class Pinned(http.client.HTTPSConnection):
    def connect(self):
        raw = socket.create_connection((public(self.host, 443), 443), timeout=7)
        self.sock = TLS.wrap_socket(raw, server_hostname=self.host)


def read_bounded(res, encoding, limit=LIMIT):
    """Stream-reads HTTP response with hard caps on BOTH wire bytes and decompressed bytes."""
    enc = (encoding or 'identity').split(',')[0].strip().lower()
    if enc in ('', 'identity'):
        data = res.read(limit + 1)
        if len(data) > limit:
            raise ValueError('response exceeds limit')
        return data
    if enc == 'gzip':
        dec = zlib.decompressobj(16 + zlib.MAX_WBITS)
    elif enc == 'deflate':
        dec = zlib.decompressobj(zlib.MAX_WBITS)
    else:
        raise ValueError('unsupported content-encoding')

    wire_total = 0
    out_total = 0
    out_chunks = []
    raw_deflate_retry = enc == 'deflate'
    first_chunk = True

    while True:
        chunk = res.read(CHUNK_SIZE)
        if not chunk:
            break
        wire_total += len(chunk)
        if wire_total > limit:
            raise ValueError('compressed payload exceeds limit')
        remaining = limit - out_total + 1
        try:
            piece = dec.decompress(chunk, remaining)
        except zlib.error:
            if first_chunk and raw_deflate_retry:
                dec = zlib.decompressobj(-zlib.MAX_WBITS)
                raw_deflate_retry = False
                piece = dec.decompress(chunk, remaining)
            else:
                raise ValueError('corrupt compressed stream')
        first_chunk = False
        out_total += len(piece)
        if out_total > limit or dec.unconsumed_tail:
            raise ValueError('decompressed payload exceeds limit')
        if piece:
            out_chunks.append(piece)

    tail = dec.flush(limit - out_total + 1)
    out_total += len(tail)
    if out_total > limit or not dec.eof:
        # Note: raw deflate may not set eof on some servers; check size strictly.
        if out_total > limit:
            raise ValueError('decompressed tail exceeds limit')
    if tail:
        out_chunks.append(tail)
    return b''.join(out_chunks)


def fetch(url, rules, payload=None, key=None):
    for _ in range(4):
        if payload is None:
            url = approved(url, rules)
        p = u.urlsplit(url)
        c = Pinned(p.hostname, timeout=7)
        try:
            headers = {
                'User-Agent': 'MirOpenCart-Newsroom/1.0 (+https://miropencart.ru/)',
                'Accept-Encoding': 'gzip, deflate, identity',
            }
            if key:
                headers.update({'Authorization': 'Api-Key ' + key, 'Content-Type': 'application/json'})
            c.request('POST' if payload else 'GET', u.urlunsplit(('', '', p.path, p.query, '')), payload, headers)
            res = c.getresponse()
            if payload is None and res.status in (301, 302, 303, 307, 308):
                url = u.urljoin(url, res.getheader('Location'))
                continue
            if res.status != 200:
                raise ValueError()
            data = read_bounded(res, res.getheader('Content-Encoding', 'identity'), LIMIT)
            return url, data
        finally:
            c.close()
    raise ValueError()


def xml(data):
    if b'\0' in data or b'<!' + b'DOCTYPE' in data.upper() or b'<!ENTITY' in data.upper():
        raise ValueError()
    return ET.fromstring(data)


def date(s):
    try:
        d = dt.datetime.fromisoformat(s)
    except ValueError:
        d = email.utils.parsedate_to_datetime(s)
    return d.date().isoformat()


class Article(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.skip = 0
        self.title = []
        self.refs = []
        self.body = 0
        self.paragraphs = []
        self.in_p = False
        self.text = []
        self.inside = False
        self.published = ''
        self.tags = {'script', 'style', 'nav', 'footer', 'form', 'svg', 'noscript', 'aside'}

    def handle_starttag(self, t, attrs):
        a = dict(attrs)
        if t in self.tags:
            self.skip += 1
        if t == 'p':
            self.in_p = True
        if t in ('article', 'p', 'main'):
            self.body += 1
        if t == 'a' and self.body and not self.skip and a.get('href') and len(self.refs) < 100:
            self.refs.append(a['href'])
        if t == 'time' and a.get('itemprop') == 'datePublished' and a.get('datetime'):
            self.published = a['datetime']
        if t == 'title':
            self.inside = True
        if t == 'meta' and (a.get('property') == 'article:published_time' or a.get('itemprop') == 'datePublished'):
            self.published = a.get('content')

    def handle_endtag(self, t):
        if t == 'p':
            self.in_p = False
        if t in ('article', 'p', 'main'):
            self.body = max(0, self.body - 1)
        if t in self.tags:
            self.skip = max(0, self.skip - 1)
        if t == 'title':
            self.inside = False

    def handle_data(self, s):
        if not self.skip:
            (self.title if self.inside else self.text).append(s)
            if self.in_p:
                self.paragraphs.append(s)


def plain(parts):
    return ' '.join(' '.join(parts).split())


def feed(url, rules):
    url, data = fetch(url, rules)
    root = xml(data)
    nodes = root.findall('.//{*}entry') + root.findall('.//{*}item')
    if not nodes:
        raise ValueError()
    for node in nodes[:30]:
        try:
            link = next((a for a in node.findall('{*}link') if a.get('rel', 'alternate') == 'alternate'), None)
            ref = (link.get('href') or link.text) if link is not None else node.findtext('{*}id')
            if not ref:
                continue
            if ref.startswith('http://php.net/releases/'):
                ref = ref.replace('http://php.net/', 'https://www.php.net/')
            dest = approved(u.urljoin(url, ref), rules)
            if dest == url:
                continue
            published = next(
                node.findtext('{*}' + k) for k in ('published', 'pubDate', 'updated') if node.findtext('{*}' + k)
            )
            yield dest, date(published), node.findtext('{*}title') or ''
        except (ValueError, TypeError, StopIteration, OverflowError):
            continue


def mailbox(c, password):
    host = c['host']
    if host not in ('mail.master83.ru', 'imap.yandex.ru', 'imap.mail.ru'):
        raise ValueError()
    with imaplib.IMAP4_SSL(host, 993, ssl_context=TLS, timeout=10) as m:
        m.login('newsroom@miropencart.ru', password)
        if m.select('INBOX', readonly=True)[0] != 'OK':
            raise ValueError()
        status, ids = m.uid('search', None, 'SINCE', (dt.date.today() - dt.timedelta(days=7)).strftime('%d-%b-%Y'))
        if status != 'OK':
            raise ValueError()
        for uid in reversed(ids[0].split()[-15:]):
            status, parts = m.uid('fetch', uid, '(BODY.PEEK[]<0.262144>)')
            if status != 'OK' or not isinstance(parts[0], tuple):
                continue
            msg = email.message_from_bytes(parts[0][1], policy=email.policy.default)
            if (
                len(msg.get_all('from', [])) != 1
                or email.utils.parseaddr(str(msg['From']))[1].lower() not in c['senders'].lower().split()
            ):
                continue
            part = msg.get_body(preferencelist=('plain', 'html'))
            if part:
                for link in re.findall(r'https://[^\s<>"\']+', part.get_content())[:20]:
                    yield link.rstrip(').,;'), '', ''


def yandex(c, key):
    body = dict(
        query=dict(searchType='SEARCH_TYPE_RU', queryText=c['query']),
        folderId=c['folder'],
        responseFormat='FORMAT_XML',
    )
    _, data = fetch('https://searchapi.api.cloud.yandex.net/v2/web/search', [], json.dumps(body).encode(), key)
    for node in xml(base64.b64decode(json.loads(data)['rawData'])).findall('.//doc/url'):
        yield node.text, '', ''


def official_release(url, day):
    patterns = {
        'php': r'https://www[.]php[.]net/releases/([0-9]+_[0-9]+_[0-9]+)[.]php',
        'opencart': r'https://github[.]com/opencart/opencart/releases/tag/v?([0-9]+(?:[.][0-9]+){2,3})',
        'ocstore': r'https://github[.]com/ocStore/ocStore/releases/tag/v?([0-9]+(?:[.][0-9]+){2,3})',
    }
    for product, pattern in patterns.items():
        match = re.fullmatch(pattern, url)
        if match:
            return dict(product=product, version=match[1].replace('_', '.'), url=url, published=day)


def _topic_tokens(title, text):
    """Extracts normalized Russian/English topic stems from title + lead for cross-feed clustering."""
    sample = (title or '') + ' ' + (title or '') + ' ' + (text or '')[:320]
    raw = re.findall(r'[а-яёa-z0-9][а-яёa-z0-9._-]{2,}', sample.lower().replace('ё', 'е'))
    tokens = set()
    for w in raw:
        w = w.strip('._-')
        if len(w) < 3 or w in STOP_WORDS or w.isdecimal():
            continue
        # Light prefix stemmer for Russian inflections (6 chars keeps meaning without over-merging)
        stem = w[:6] if re.search(r'[а-я]', w) and len(w) > 6 else w
        if stem not in STOP_WORDS:
            tokens.add(stem)
    return tokens


def _same_topic(tok_a, tok_b):
    if not tok_a or not tok_b:
        return False
    shared = tok_a & tok_b
    if len(shared) < 2:
        return False
    union_len = len(tok_a | tok_b)
    jaccard = len(shared) / union_len if union_len else 0.0
    if jaccard >= 0.24:
        return True
    if len(shared) >= 3 and any(any(t.startswith(a) for a in ANCHOR_TOKENS) for t in shared):
        return True
    return False


RU_CORE_HOSTS = {
    'oborot.ru', 'e-pepper.ru', 'new-retail.ru', 'retail.ru', 'www.retail.ru',
    'habr.com', 'vc.ru', 'datainsight.ru', 'nalog.gov.ru', 'www.nalog.gov.ru',
    'cbr.ru', 'www.cbr.ru', 'xn--80ajghhoc2aj1c8b.xn--p1ai', 'yookassa.ru',
    'cdek.ru', 'www.cdek.ru', 'shopolog.ru', 't-j.ru', 'www.php.net', 'php.net',
    'github.com', 'www.opencart.com',
}


def _ru_ecom_priority(item):
    """Ranks Russian e-commerce & OpenCart/PHP sources ahead of narrow EU/US-only retail feeds."""
    url = item.get('url', '')
    host = (u.urlsplit(url).hostname or '').lower()
    title = item.get('title', '')
    has_cyrillic = bool(re.search(r'[а-яА-ЯёЁ]{3,}', title))
    low = (title + ' ' + url).lower()
    is_core_tech = any(k in low for k in ('opencart', 'ocstore', 'php.net/releases', 'github.com/opencart', 'github.com/ocstore'))
    if is_core_tech or has_cyrillic or host in RU_CORE_HOSTS:
        return 2
    if any(k in low for k in ('google', 'search console', 'seo', 'ecommerce', 'php')):
        return 1
    return 0


def cluster_items(items):
    """Groups articles across distinct domains covering the same event and annotates peer URLs."""
    enriched = []
    for item in items:
        cp = dict(item)
        cp['_host'] = u.urlsplit(cp['url']).hostname or ''
        cp['_tokens'] = _topic_tokens(cp.get('title', ''), cp.get('text', ''))
        enriched.append(cp)

    clusters = []  # list of lists of indices
    for idx, item in enumerate(enriched):
        placed = False
        for group in clusters:
            # Prefer matching an existing cluster with at least one article from a similar topic
            if any(_same_topic(item['_tokens'], enriched[m]['_tokens']) for m in group):
                group.append(idx)
                placed = True
                break
        if not placed:
            clusters.append([idx])

    result = []
    for cid, group in enumerate(clusters):
        hosts = {enriched[i]['_host'] for i in group if enriched[i]['_host']}
        corroborated = len(hosts)
        for i in group:
            cur = enriched[i]
            peers = []
            seen_hosts = {cur['_host']}
            for j in group:
                if i == j:
                    continue
                other = enriched[j]
                if other['_host'] and other['_host'] not in seen_hosts:
                    seen_hosts.add(other['_host'])
                    peers.append(other['url'])
                    if len(peers) == 3:
                        break
            cur['cluster'] = cid
            cur['corroborated'] = corroborated
            cur['peers'] = peers
            result.append(cur)

    for cur in result:
        cur.pop('_host', None)
        cur.pop('_tokens', None)

    # Prioritize Russian e-commerce & OpenCart/ocStore/PHP stories + multi-source corroborated stories
    for cur in result:
        cur['ru_priority'] = _ru_ecom_priority(cur)
    result.sort(
        key=lambda x: (x['corroborated'] > 1, x['ru_priority'], x['corroborated'], x.get('date', '')),
        reverse=True,
    )
    return result


def collect(cfg):
    c = cfg['config']
    rules = c['rules'].split()
    cutoff = (dt.date.fromisoformat(cfg['today']) - dt.timedelta(days=c['days'])).isoformat()
    recent = lambda d: cutoff <= d <= cfg['today']
    warnings = []
    found = {}
    releases = {}
    jobs = [('RSS ' + u.urlsplit(url).netloc, feed(url, rules)) for url in c['feeds'].split()]
    if c['mail']:
        jobs.insert(0, ('IMAP', mailbox(c, cfg['password'])))
    if c['yandex']:
        jobs.append(('Яндекс', yandex(c, cfg['key'])))
    jobs.append(('EasyTokens', [(x, '', '') for x in cfg['web']]))
    jobs.append(('Редактор', [(x, '', '') for x in c['links'].split()]))

    def load(job):
        channel, rows = job
        try:
            return channel, list(rows)
        except Exception:
            return channel, None

    with concurrent.futures.ThreadPoolExecutor(5) as pool:
        batches = list(pool.map(load, jobs))
    for channel, rows in batches:
        if rows is None:
            warnings.append(channel)
            continue
        try:
            for url, d, t in rows:
                try:
                    url = approved(url, rules)
                except (ValueError, AttributeError):
                    continue
                if d and recent(d) and channel in ('RSS github.com', 'RSS www.php.net'):
                    release = official_release(url, d)
                    if release:
                        releases[url] = release
                if (not d or recent(d)) and url not in cfg['exclude']:
                    found.setdefault(url, (channel, d, t))
        except Exception:
            warnings.append(channel)

    def read(entry):
        url, (channel, d, t) = entry
        try:
            url, raw = fetch(url, rules)
            page = Article()
            markup = raw.decode('utf-8', errors='replace')
            page.feed(markup)
            if not page.published:
                match = re.search(r'"datePublished"\s*:\s*"(\d{4}-\d{2}-\d{2})[T "]', markup)
                if match:
                    page.published = match.group(1)
            text = plain(page.paragraphs)
            if len(text) < 350:
                text = plain(page.text)
            d = date(page.published) if page.published else d
            title = plain([t] if t else page.title)
            if (recent(d or '') or (cfg.get('background') and (not d or d <= cfg['today']))) and title and len(text) > 200 and url not in cfg['exclude']:
                refs = []
                if c.get('follow'):
                    for href in page.refs:
                        try:
                            ref = approved(u.urljoin(url, href), rules)
                            if (
                                u.urlsplit(ref).hostname != u.urlsplit(url).hostname
                                and u.urlsplit(ref).path.strip('/')
                                and ref not in refs
                            ):
                                refs.append(ref)
                        except ValueError:
                            continue
                        if len(refs) == 4:
                            break
                return dict(
                    refs=refs,
                    channel=channel,
                    url=url,
                    title=title[:180],
                    date=d or '',
                    text=text[:7000],
                    sha256=hashlib.sha256(text[:7000].encode()).hexdigest(),
                )
        except Exception:
            return False

    # Round-robin across publishers so a busy feed cannot crowd out releases.
    publishers = {}
    for entry in sorted(found.items(), key=lambda x: x[1][1] or cfg['today'], reverse=True):
        publishers.setdefault(u.urlsplit(entry[0]).hostname, []).append(entry)
    ranked = [group[i] for i in range(24) for group in publishers.values() if len(group) > i][:24]
    articles = {}
    with concurrent.futures.ThreadPoolExecutor(4) as pool:
        for item in pool.map(read, ranked):
            if item:
                articles[item['url']] = item
            elif item is False:
                warnings.append('страница')

    clustered = cluster_items(list(articles.values()))
    return dict(
        releases=list(releases.values()),
        items=clustered[:18],
        warnings=sorted(set(warnings)),
        links=len(found),
    )


if __name__ == '__main__':
    resource.setrlimit(resource.RLIMIT_AS, (512 << 20, 512 << 20))
    resource.setrlimit(resource.RLIMIT_CPU, (10, 12))
    json.dump(collect(json.load(sys.stdin)), sys.stdout)
