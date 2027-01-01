"""One bounded read-only IMAPS poll. Secrets arrive via stdin, no message logs."""
import datetime as dt
import email.policy
import base64
import urllib.parse
import email.utils
import hashlib
import html.parser
import imaplib
import io
import json
import re
import resource
import select
import ssl
import subprocess
import sys
import time
import zipfile
import xml.etree.ElementTree as ET

BOX = 'newsroom@miropencart.ru'
LIMIT = 8 * 1024 * 1024
KINDS = {'статья':'article','новость':'news','обзор':'review','инструкция':'guide',
         'доработать':'edit','источник':'source','без правок':'copy','готово':'edit'}

class ArtworkReferences(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.cids = set()
        self.inline = []
        self.skip = 0

    def handle_starttag(self, tag, attrs):
        if tag in ('style','script','head'):
            self.skip += 1
        if tag == 'img' and not self.skip:
            src = (dict(attrs).get('src') or '').strip()
            if src[:4].lower()=='cid:':
                self.cids.add(urllib.parse.unquote(src[4:]).strip('<>'))
            elif re.match('^data:image/(?:jpeg|png|avif);base64,',src,re.I):
                self.inline.append(src.partition(',')[2])
    def handle_endtag(self, tag):
        if tag in ('style','script','head') and self.skip:
            self.skip -= 1

# Rich text and literal Markdown often share one MIME part. Never forward
# the sender's HTML, CSS or remote images.
def escape_text(s):
    s = re.sub(r'[ \t\r\n\f]+', ' ', s)
    s = s.replace('&', '&amp;').replace('<', '&lt;').replace('>', '&gt;')
    return re.sub(r'([\\*_\x60\[\]~|#])', r'\\\1', s)

def wrap(s, delim):
    core = s.strip()
    if not core:
        return s
    return (' ' if s[0].isspace() else '') + delim + core + delim + (' ' if s[-1].isspace() else '')

def table_md(rows):
    if not rows:
        return ''
    width = max(map(len, rows))
    if not width or width > 64 or len(rows) * width > 8000:
        raise ValueError('table size')
    def cell(text):
        # A physical newline ends a GFM table row.
        return re.sub(r'(?<!\\)\|', r'\\|', re.sub(r' *\n+ *', '<br>', text.strip()))
    out = ['| ' + ' | '.join(cell(v) for v in row + ['']*(width-len(row))) + ' |' for row in rows]
    out.insert(1, '|' + ' --- |'*width)
    return '\n\n' + '\n'.join(out) + '\n\n'

# Match syntax in *visible text nodes*, never markup we generated ourselves.
# Keep the expression linear on long, untrusted lines.
MD_HINT = re.compile(
    r'(?:^|\n)[ \t]{0,3}(?:#{1,6}\s|>\s?|[-+*•▪◦]\s|[0-9]{1,9}[.)]\s|[:|]?-{3,}|:\s|[`~]{3})'
    r'|(?:\*\*|__|~~|`|\]\(|\]\[|\[\^|[|:]\s*-{2}|==|\\[*_`~#\[\]])'
    r'|(?<!\w)[*_~^][^\s*_~^][^\n*_~^]{0,512}[*_~^](?!\w)'
    r'|\w[~^][\w+-]{1,32}[~^]'
)
FENCE = re.compile(r'^ {0,3}(`{3,}|~{3,})(.*)$')

def markdown_lines(text, rich=False):
    """Keep author escapes, indentation and literal fenced code intact."""
    lines = []
    fence = None
    for line in text.replace('\r\n','\n').replace('\r','\n').split('\n'):
        mark = FENCE.match(line)
        if fence:
            if mark and mark[1][0] == fence[0] and len(mark[1]) >= len(fence) and not mark[2].strip():
                fence = None
            if rich:
                line = html.unescape(line)
        elif mark:
            fence = mark[1]
        else:
            line = re.sub(r'^([ \t]{0,3})[•▪◦][ \t\u00a0]+', r'\1- ', line)
        lines.append(line)
    return '\n'.join(lines)

def markdown_body(msg):
    # get_body() does not recognize text/markdown. Do not select an attachment
    # or a forwarded message as the article.
    if msg.is_attachment() or msg.get_filename():
        return None
    if msg.get_content_type() == 'text/markdown':
        return msg
    if msg.get_content_type() in ('multipart/mixed','multipart/related','multipart/alternative'):
        parts = msg.iter_parts()
        if msg.get_content_subtype() != 'alternative':
            root = next(parts, None)
            return markdown_body(root) if root is not None else None
        for part in parts:
            found = markdown_body(part)
            if found is not None:
                return found
    return None

class RichBody(html.parser.HTMLParser):
    VOID = set('area base br col embed hr img input link meta param source track wbr'.split())
    HIDDEN = set('head script style title template noscript svg math iframe object'.split())
    BLOCK = set('div p section main article header footer address aside figure figcaption'.split())

    def __init__(self, markdown=False):
        super().__init__()
        self.markdown = markdown
        self.has_markdown = False
        self.stack = [('root', {}, [])]
        self.count = 0
        self.links = []

    def handle_starttag(self, tag, attrs):
        self.count += 1
        if self.count > 12000 or len(self.stack) > 80:
            raise ValueError('HTML complexity')
        if tag in self.VOID:
            if tag == 'br':
                self.stack[-1][2].append('\n' if self.markdown else '  \n')
            if tag == 'hr':
                self.stack[-1][2].append('\n\n---\n\n')
            return
        if self.stack[-1][0] == 'p' and (tag in self.BLOCK or tag in ('table','ol','ul')):
            self.handle_endtag('p')
        if tag in ('td','th','li','tr') and self.stack[-1][0] == tag:
            self.handle_endtag(tag)
        attributes = dict(attrs)
        style = {}
        for prop in (attributes.get('style') or '').lower().split(';'):
            key, _, val = prop.partition(':')
            style[key.strip()] = val.partition('!')[0].strip()
        attributes['style'] = style
        if tag in self.HIDDEN or 'hidden' in attributes or style.get('display')=='none' or style.get('visibility')=='hidden':
            attributes['hidden'] = True
        self.stack.append((tag, attributes, []))

    def handle_data(self, s):
        if self.stack[-1][0] in ('ol','ul','tr','table','tbody','thead','tfoot') and not s.strip():
            return
        if any(t == 'pre' for t,_,_ in self.stack):
            self.stack[-1][2].append(s)
        else:
            if not self.has_markdown and not any('hidden' in a or t in ('code','a') for t,a,_ in self.stack):
                self.has_markdown = bool(MD_HINT.search(s))
            if self.markdown and not any(t in ('code','a') for t,_,_ in self.stack):
                # HTML was decoded by HTMLParser. A literal "<" may not
                # introduce raw tags. Leave ">" available for quotations.
                value = re.sub(r'[\t\r\n\f ]+', ' ', s).replace('\u00a0',' ')
                self.stack[-1][2].append(value.replace('&','&amp;').replace('<','&lt;'))
            else:
                self.stack[-1][2].append(escape_text(s))

    def handle_endtag(self, tag):
        if tag in self.VOID:
            return
        for i in range(len(self.stack)-1, 0, -1):
            if self.stack[i][0] == tag:
                while len(self.stack)>i:
                    self.finish()
                break

    def finish(self):
        tag, attrs, parts = self.stack.pop()
        parent, meta, out = self.stack[-1]
        if 'hidden' in attrs or any('hidden' in a for _,a,_ in self.stack):
            return
        css = attrs['style']
        if tag == 'tr':
            if parent in ('thead','tbody','tfoot','table') and any(isinstance(c,tuple) for c in parts):
                out.append([c[0] for c in parts if isinstance(c,tuple)])
            return
        if tag in ('thead','tbody','tfoot') and parent=='table':
            out.extend(r for r in parts if isinstance(r,list))
            return
        if tag=='table':
            rows=[r for r in parts if isinstance(r,list)]
            if attrs.get('role') in ('presentation','none'):
                out.append('\n\n' + '\n\n'.join(c.strip() for r in rows for c in r) + '\n\n')
            else:
                out.append(table_md(rows))
            return
        s = ''.join(v for v in parts if isinstance(v,str))
        if not s and tag not in ('td','th'):
            return
        if any(t=='pre' for t,_,_ in self.stack):
            out.append(s)
            return
        if tag=='pre':
            fence = chr(96) * max([3] + [len(m)+1 for m in re.findall(r'\x60+',s)])
            out.append('\n\n'+fence+'\n'+s.rstrip('\n')+'\n'+fence+'\n\n')
            return
        if tag=='code':
            core = re.sub(r'\\([\\*_\x60\[\]~|#])',r'\1',html.unescape(s))
            fence = chr(96)*max([1]+[len(m)+1 for m in re.findall(r'\x60+',core)])
            s = fence+' '+core+' '+fence
        else:
            if tag in ('b','strong') or css.get('font-weight') in ('bold','bolder','600','700','800','900'):
                s = wrap(s, '**')
            if tag in ('i','em') or css.get('font-style') in ('italic','oblique'):
                s = wrap(s, '*')
            if tag in ('s','del','strike') or 'line-through' in css.get('text-decoration',''):
                s = wrap(s, '~~')
        if tag in ('td','th') and parent=='tr':
            out.append((s.strip(),))
            return
        if tag=='a':
            href=(attrs.get('href') or '').strip()
            if re.fullmatch(r'https://[^\s<>\\\x00-\x1f\x7f"]{1,2048}', href, re.I):
                try:
                    url=urllib.parse.urlsplit(href)
                    ok=url.hostname and not url.username and not url.password
                except ValueError:
                    ok=False
                if ok:
                    self.links.append(href)
                    # Some mail clients auto-link the URL in [caption](URL).
                    # Preserve a single destination, not a nested Markdown link.
                    if self.markdown and out and isinstance(out[-1],str) and out[-1].endswith('](') and s.strip() == escape_text(href):
                        out.append(href.replace('&','&amp;').replace('|','%7C'))
                        return
                    s = '[' + s.strip() + '](<' + href.replace('&','&amp;').replace('|','%7C') + '>)'
        if tag=='li':
            num=meta.setdefault(None,int(meta['start']) if re.fullmatch(r'[0-9]{1,6}',meta.get('start') or '') else 1)
            meta[None]=num+1
            bullet=f'{num}. ' if parent=='ol' else '- '
            s=bullet+s.strip().replace('\n','\n'+' '*len(bullet))+'\n'
        elif tag in ('ul','ol'):
            s = '\n\n'+s.strip()+'\n\n'
        elif tag=='blockquote':
            s = '\n\n'+ '\n'.join('> '+line for line in s.strip().splitlines())+'\n\n'
        elif re.fullmatch(r'h[1-6]',tag):
            s = '\n\n'+'#'*int(tag[1])+' '+s.strip()+'\n\n'
        elif tag=='div' and self.markdown:
            # One div per line is common in webmail. Preserve empty lines
            # and spaces used by nested lists, tables and code fences.
            s = ('' if not out or str(out[-1]).endswith('\n') else '\n')+s.rstrip('\n')+'\n'
        elif tag in self.BLOCK:
            s = '\n\n'+s.strip()+'\n\n'
        out.append(s)

    def convert(self, text):
        if len(text)>524288:
            # Image data is handled independently by artwork(), under the MIME size limit.
            text=re.sub(r'data:image/(?:jpeg|png|avif);base64,[A-Za-z0-9+/=\r\n]+', '', text, flags=re.I)
        if len(text)>524288:
            raise ValueError('HTML size')
        self.feed(text.replace('\r\n','\n').replace('\r','\n'))
        self.close()
        while len(self.stack)>1:
            self.finish()
        result=''.join(v for v in self.stack[0][2] if isinstance(v,str))
        if self.has_markdown and not self.markdown:
            parser = RichBody(markdown=True)
            result = parser.convert(text)
            self.links = parser.links
            return result
        if self.markdown:
            return markdown_lines(result,rich=True).strip()
        return re.sub(r'\n(?:[ \t]*\n)+','\n\n',result).strip()

def docx_md(root):
    def val(node):
        return next((v for k,v in node.attrib.items() if k.split('}')[-1]=='val'),'') if node is not None else ''
    def on(r,style):
        n = r.find('./{*}rPr/{*}'+style)
        return n is not None and val(n) not in ('false','0','off')
    def paragraph(p):
        words=[]
        for r in p.iterfind('.//{*}r'):
            s=''.join(escape_text(n.text or '') if n.tag.split('}')[-1]=='t' else
                    '  \n' if n.tag.split('}')[-1]=='br' else ' ' if n.tag.split('}')[-1]=='tab' else '' for n in r)
            if on(r,'b'):
                s=wrap(s,'**')
            if on(r,'i'):
                s=wrap(s,'*')
            words.append(s)
        s=''.join(words) if words else ''.join(escape_text(n.text or '') for n in p.iterfind('.//{*}t'))
        heading=re.fullmatch(r'(?:heading|заголовок)\s*([1-6])',val(p.find('./{*}pPr/{*}pStyle')),re.I)
        return ('#'*int(heading[1])+' ' if heading else '')+s.strip()
    body=root.find('./{*}body')
    blocks=[]
    for n in (body if body is not None else root):
        if n.tag.split('}')[-1]=='p':
            blocks.append(paragraph(n))
        elif n.tag.split('}')[-1]=='tbl':
            rows=[['\n'.join(paragraph(p) for p in cell.iterfind('.//{*}p')) for cell in row.iterfind('./{*}tc')] for row in n.iterfind('./{*}tr')]
            blocks.append(table_md(rows).strip())
    return '\n\n'.join(x for x in blocks if x)

def routing(subject):
    first = re.match(r'^\[([^]]+)\]\s*',subject)
    kind = KINDS.get(first[1].strip().casefold(),'auto') if first else 'auto'
    rest = subject[first.end():] if first and kind!='auto' else subject
    dest = 'news' if kind=='news' else 'blog'
    marker = re.match(r'^\[\s*(новость|блог)\s*\]\s*',rest,re.I)
    if marker and kind not in ('auto','news','source'):
        return kind, 'news' if marker[1].casefold()=='новость' else 'blog', rest[marker.end():], rest
    return kind, dest, rest, rest


def attachment(ext, data):
    if ext in ('txt','md'):
        try:
            return data.decode('utf-8-sig')
        except UnicodeDecodeError:
            return data.decode('cp1251')
    if ext == 'docx':
        with zipfile.ZipFile(io.BytesIO(data)) as z:
            info = z.getinfo('word/document.xml')
            if info.file_size > 2000000 or len(z.infolist()) > 1000:
                raise ValueError()
            xml = z.read(info)
            if b'<!' in xml or b'\x00' in xml:
                raise ValueError()
            root = ET.fromstring(xml)
            return docx_md(root)
    if ext == 'pdf' and data.startswith(b'%PDF-'):
        return subprocess.run(['/usr/bin/pdftotext','-enc','UTF-8','-','-'],input=data,
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                              check=True, timeout=8).stdout.decode()
    raise ValueError()

def release_time(msg, signed, tags):
    # A DKIM-authenticated draft can be offered for review even if its
    # delivery metadata is insufficient for unattended publication.
    if not {'from', 'to', 'date', 'subject'}.issubset(signed):
        return None
    if len(msg.get_all('To', [])) != 1 or len(msg.get_all('Date', [])) != 1:
        return None
    try:
        if not any(a.addr_spec.lower() == BOX for a in msg['To'].addresses):
            return None
        date = email.utils.parsedate_to_datetime(str(msg['Date']))
        if date.tzinfo is None:
            return None
        sent = int(date.timestamp())
        signing = int(tags.get('t', sent))
        return min(sent, signing) if abs(sent - signing) <= 86400 else None
    except (ValueError, TypeError, OverflowError, AttributeError):
        return None

def trusted(raw, msg, sender):
    import dkim
    domain = sender.split('@')[1]
    # Require the actual author domain and a signed subject. Never trust forwarded headers.
    for i, sig in enumerate(msg.get_all('DKIM-Signature',[])[:3]):
        tags = {k.strip():v.strip() for k,v in (p.split('=',1) for p in str(sig).split(';') if '=' in p)}
        signed = re.sub(r'\s','',tags.get('h','').lower()).split(':')
        if (tags.get('d','').lower().strip() == domain and 'subject' in signed
                and 'l' not in tags and dkim.DKIM(raw,timeout=6).verify(idx=i)):
            return {"signed_at":release_time(msg, signed, tags)}
    return False

# Only MIME payloads in the signed message can supply artwork. Never fetch
# network images, even when they look like a cover.
IMAGE_EXT = {'jpg','jpeg','png','avif'}
class CoverError(ValueError):
    pass

def artwork(msg):
    html_part = msg.get_body(preferencelist=('html',))
    refs = ArtworkReferences()
    if html_part:
        refs.feed(html_part.get_content())
    choices = [[],[],[]]
    def collect(raw,name,inline):
        if not raw or len(raw)>LIMIT:
            raise CoverError()
        explicit = name.rsplit('.',1)[0].strip().casefold() in ('обложка','cover')
        # Signature icons and trackers are not illustrations.
        if inline and not explicit and len(raw)<1024:
            return
        if not raw.startswith((b'\xff\xd8\xff',b'\x89PNG\r\n\x1a\n')) and raw[4:12]!=b'ftypavif':
            raise CoverError()
        bucket = choices[0 if explicit else 2 if inline else 1]
        if raw not in bucket:
            bucket.append(raw)
    for part in msg.walk():
        if part.get_content_maintype() == 'message':
            raise CoverError()
        name = part.get_filename() or ''
        ext = name.rsplit('.',1)[-1].lower()
        cid = str(part.get('Content-ID','')).strip('<>')
        linked = cid and cid in refs.cids
        attached = part.get_content_disposition()=='attachment' or (
            name and part.get_content_disposition()!='inline' and not linked)
        if not attached and not linked:
            continue
        if ext in IMAGE_EXT or part.get_content_type() in ('image/png','image/jpeg','image/avif'):
            collect(part.get_payload(decode=True),name,not attached)
        elif attached and part.get_content_maintype()=='image':
            raise CoverError()
    for data in refs.inline:
        try:
            collect(base64.b64decode(''.join(data.split()),validate=True),'',True)
        except ValueError as exc:
            raise CoverError() from exc
    for priority,bucket in enumerate(choices):
        if len(bucket)>1:
            raise CoverError()
        if bucket:
            return dict(art=base64.b64encode(bucket[0]).decode('ascii'),art_inline=priority==2)
    return {}

def parse(raw, allowed, formats):
    msg = email.message_from_bytes(raw, policy=email.policy.default)
    if len(msg.get_all('from',[])) != 1 or len(msg.get_all('subject',[])) != 1:
        return None
    if len(msg.get_all('Message-ID',[]))>1 or msg['From'].defects or len(msg['From'].addresses) != 1:
        return None
    sender = msg['From'].addresses[0].addr_spec.lower()
    if sender not in allowed or msg.get('Auto-Submitted','no').lower() != 'no':
        return None
    verification = trusted(raw,msg,sender)
    if not verification:
        return {'error':'signature'}
    subject = str(msg['Subject']).strip()
    kind,destination,subject,identity = routing(subject)
    # Keep the original fingerprint when an old UID is replayed after upgrade.
    body = markdown_body(msg) or msg.get_body(preferencelist=('html','plain'))
    text = body.get_content() if body else ''
    if len(text) > 524288 and body.get_content_type() != 'text/html':
        return dict(error='attachment',subject=subject[:200])
    linked = []
    if body and body.get_content_type() == 'text/html':
        parser = RichBody()
        try:
            text = parser.convert(text)
        except (ValueError, RecursionError):
            return dict(error='attachment',subject=subject[:200])
        linked = parser.links
        if not text:
            plain = msg.get_body(preferencelist=('plain',))
            text = plain.get_content() if plain else ''
            text = markdown_lines(text)
    else:
        text = markdown_lines(text)
    files = []
    result = dict(sender=sender,subject=subject[:200],kind=kind,destination=destination,
                  key=hashlib.sha256((sender+'\0'+identity+'\0'+str(msg['Message-ID'] or '')).encode()+b'\0'+raw.partition(b'\r\n\r\n')[2]).hexdigest())
    try:
        if kind!='source':
            result.update(artwork(msg))
        for part in msg.walk():
            if part.is_multipart() or part is body:
                continue
            name = part.get_filename() or ''
            ext = name.rsplit('.',1)[-1].lower()
            if part.get_content_maintype()=='image' or ext in IMAGE_EXT:
                continue
            if not name and part.get_content_disposition()!='attachment' and part.get_content_type() in ('text/plain','text/html','text/markdown'):
                continue
            if ext == 'markdown':
                ext = 'md'
            if ext not in formats or len(files) >= 3:
                raise ValueError()
            content = attachment(ext,part.get_payload(decode=True)).strip()
            if ext in ('txt','md'):
                if len(content)>30000:
                    raise ValueError()
                content = markdown_lines(content)
            if not content:
                raise ValueError()
            files.append(dict(name=name[:120],text=content))
        result.update(body=text.strip(),files=files)
        if kind == 'copy' and isinstance(verification, dict):
            result['signed_at'] = verification.get('signed_at')
            if not (1 <= len(subject) <= 160) or subject.startswith('[') or msg['Subject'].defects:
                result['signed_at'] = None
            # Exclude mutable delivery headers, image encoding and attachment names.
            article = files[0]['text'] if files else text.strip()
            canonical = subject + '\0' + article.replace('\r\n','\n')
            result['copy_digest'] = hashlib.sha256(canonical.encode()).hexdigest()
        if any('\x00' in x for x in [subject]+[f['name'] for f in files]):
            raise ValueError()
        found = [s.rstrip(").,;") for s in re.findall(r"https://[^\s<>\x22\x27]+",re.sub(r"\]\(<https://[^>]+>\)", "", text)+"\n"+"\n".join(f["text"] for f in files))[:12]]
        result["links"] = list(dict.fromkeys(linked+[html.unescape(x) for x in found]))[:12]
        if len(text)+sum(len(f['text']) for f in files)>30000 or '\x00' in str(text) or any('\x00' in f['text'] for f in files):
            raise ValueError()
        if not (text.strip() or files or subject) or (kind=='copy' and (len(files)>1 or not (files or text.strip()))):
            raise ValueError()
    except CoverError:
        return dict(error='cover')
    except Exception:
        return dict(error='attachment',subject=subject[:200])
    return result

def idle(m, seconds):
    if not seconds or b'IDLE' not in m.capability()[1][0].split():
        return False
    tag = m._new_tag()
    m.send(tag+b' IDLE\r\n')
    if not m.readline().startswith(b'+'):
        raise ValueError()
    select.select([m.sock],[],[],seconds)
    m.send(b'DONE\r\n')
    m._command_complete('IDLE',tag)
    return True

def poll(c):
    host = c['host']
    if host not in ('mail.master83.ru','imap.yandex.ru','imap.mail.ru'):
        raise ValueError()
    with imaplib.IMAP4_SSL(host,993,timeout=15,ssl_context=ssl.create_default_context()) as m:
        m.login(BOX,c['password'])
        if m.select('INBOX',readonly=True)[0]!='OK':
            raise ValueError()
        if c.get("probe"):
            return {}
        validity = int(m.response('UIDVALIDITY')[1][0])
        last = c['last'] if c['validity']==validity else 0
        def search():
            since = (dt.date.today()-dt.timedelta(days=c['days'])).strftime('%d-%b-%Y')
            status,data = m.uid('search',None,'UID',str(last+1)+':*','SINCE',since)
            if status!='OK':
                raise ValueError()
            return [int(x) for x in data[0].split() if int(x)>last]
        ids = search()
        waited = False
        if not ids and c['idle']:
            waited = idle(m,c['idle'])
            ids = search()
        rows = []
        for uid in ids[:5]:
            status,parts=m.uid('fetch',str(uid),'(INTERNALDATE RFC822.SIZE BODY.PEEK[]<0.'+str(LIMIT+1)+'>)')
            if status!='OK' or not isinstance(parts[0],tuple):
                raise ValueError()
            raw=parts[0][1]
            if len(raw)>LIMIT:
                row={'error':'size'}
            else:
                try:
                    row=parse(raw,c['senders'].lower().split(),c['formats'].split())
                except Exception:
                    row={'error':'parse'}
            if row:
                stamp = imaplib.Internaldate2tuple(parts[0][0])
                rows.append(dict(row,uid=uid,received_at=int(time.mktime(stamp)) if stamp else None))
            last=uid
        return dict(rows=rows,validity=validity,last=last,waited=waited,more=len(ids)>5,seen=min(5,len(ids)))

if __name__=='__main__':
    resource.setrlimit(resource.RLIMIT_AS,(384<<20,384<<20))
    resource.setrlimit(resource.RLIMIT_CPU,(18,20))
    print(json.dumps(poll(json.load(sys.stdin)),ensure_ascii=False))
