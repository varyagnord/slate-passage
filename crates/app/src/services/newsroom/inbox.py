"""One bounded read-only IMAPS poll. Secrets arrive via stdin, no message logs."""
import datetime as dt
import email.policy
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
        self.skip = 0

    def handle_starttag(self, tag, attrs):
        if tag in ('style','script','head'):
            self.skip += 1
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

def trusted(raw, msg, sender):
    import dkim
    domain = sender.split('@')[1]
    # Require the actual author domain and a signed subject. Never trust forwarded headers.
    for i, sig in enumerate(msg.get_all('DKIM-Signature',[])[:3]):
        tags = dict(p.strip().split('=',1) for p in str(sig).split(';') if '=' in p)
        signed = re.sub(r'\s','',tags.get('h','').lower()).split(':')
        if (tags.get('d','').lower().strip() == domain and 'subject' in signed
                and 'l' not in tags and dkim.DKIM(raw,timeout=6).verify(idx=i)):
            return True
    return False

def parse(raw, allowed, formats):
    msg = email.message_from_bytes(raw, policy=email.policy.default)
    if len(msg.get_all('from',[])) != 1 or len(msg.get_all('subject',[])) != 1:
        return None
    if len(msg.get_all('Message-ID',[]))>1 or msg['From'].defects or len(msg['From'].addresses) != 1:
        return None
    sender = msg['From'].addresses[0].addr_spec.lower()
    if sender not in allowed or msg.get('Auto-Submitted','no').lower() != 'no':
        return None
    if not trusted(raw,msg,sender):
        return {'error':'signature'}
    subject = str(msg['Subject']).strip()
    match = re.match(r'^\[([^]]+)\]\s*',subject)
    kind = KINDS.get(match[1].casefold(),'auto') if match else 'auto'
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
        for part in msg.iter_attachments():
            if part.get_content_disposition() == 'inline' and part.get_content_maintype() == 'image':
                continue
            name = part.get_filename() or ''
            ext = name.rsplit('.',1)[-1].lower()
            if ext not in formats or len(files) >= 3:
                raise ValueError()
            content = attachment(ext,part.get_payload(decode=True)).strip()
            if not content:
                raise ValueError()
            files.append(dict(name=name[:120],text=content))
        result.update(body=text.strip(),files=files)
        if any('\x00' in x for x in [subject]+[f['name'] for f in files]):
            raise ValueError()
        result["links"] = [s.rstrip(").,;") for s in re.findall(r"https://[^\s<>\x22\x27]+",text+"\n"+"\n".join(f["text"] for f in files))[:12]]
        if len(text)+sum(len(f['text']) for f in files)>30000 or '\x00' in str(text) or any('\x00' in f['text'] for f in files):
            raise ValueError()
        if not (text.strip() or files or subject) or (kind=='copy' and len(files)>1):
            raise ValueError()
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
            status,parts=m.uid('fetch',str(uid),'(RFC822.SIZE BODY.PEEK[]<0.'+str(LIMIT+1)+'>)')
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
                rows.append(dict(row,uid=uid))
            last=uid
        return dict(rows=rows,validity=validity,last=last,waited=waited,more=len(ids)>5,seen=min(5,len(ids)))

if __name__=='__main__':
    resource.setrlimit(resource.RLIMIT_AS,(384<<20,384<<20))
    resource.setrlimit(resource.RLIMIT_CPU,(18,20))
    print(json.dumps(poll(json.load(sys.stdin)),ensure_ascii=False))
