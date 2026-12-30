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

class Text(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.parts = []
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
        if tag in ('br','p','li','div'):
            self.parts.append('\n')
        if not self.skip and tag == 'a' and (url := dict(attrs).get('href','')).startswith('https://'):
            self.parts.append(' '+url+' ')

    def handle_endtag(self, tag):
        if tag in ('style','script','head') and self.skip:
            self.skip -= 1

    def handle_data(self, data):
        if not self.skip:
            self.parts.append(data)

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
            return '\n'.join(''.join(n.text or '' for n in p.iterfind('.//{*}t'))
                             for p in root.iterfind('.//{*}p'))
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
    refs = Text()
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
    match = re.match(r'^\[([^]]+)\]\s*',subject)
    kind = KINDS.get(match[1].strip().casefold(),'auto') if match else 'auto'
    if match and kind != 'auto':
        subject = subject[match.end():]
    body = msg.get_body(preferencelist=('plain','html'))
    text = body.get_content() if body else ''
    if body and body.get_content_type() == 'text/html':
        parser = Text()
        parser.feed(text)
        text = ''.join(parser.parts)
    files = []
    result = dict(sender=sender,subject=subject[:200],kind=kind,
                  key=hashlib.sha256((sender+'\0'+subject+'\0'+str(msg['Message-ID'] or '')).encode()+b'\0'+raw.partition(b'\r\n\r\n')[2]).hexdigest())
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
            if not name and part.get_content_disposition()!='attachment' and part.get_content_type() in ('text/plain','text/html'):
                continue
            if ext not in formats or len(files) >= 3:
                raise ValueError()
            content = attachment(ext,part.get_payload(decode=True)).strip()
            if not content:
                raise ValueError()
            files.append(dict(name=name[:120],text=content))
        result.update(body=text.strip(),files=files)
        if kind == 'copy' and isinstance(verification, dict):
            result['signed_at'] = verification.get('signed_at')
            if not (1 <= len(subject) <= 160) or re.match(r'^\[([^]]+)\]',subject) or msg['Subject'].defects:
                result['signed_at'] = None
            # Exclude mutable delivery headers, image encoding and attachment names.
            article = files[0]['text'] if files else text.strip()
            canonical = subject + '\0' + article.replace('\r\n','\n')
            result['copy_digest'] = hashlib.sha256(canonical.encode()).hexdigest()
        if any('\x00' in x for x in [subject]+[f['name'] for f in files]):
            raise ValueError()
        result["links"] = [s.rstrip(").,;") for s in re.findall(r"https://[^\s<>\x22\x27]+",text+"\n"+"\n".join(f["text"] for f in files))[:12]]
        if len(text)+sum(len(f['text']) for f in files)>30000 or '\x00' in str(text) or any('\x00' in f['text'] for f in files):
            raise ValueError()
        if not (text.strip() or files or subject) or (kind=='copy' and len(files)>1):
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
