"""Offline MIME fixtures only. The real Yandex DKIM path is tested separately."""
import base64
import io
import runpy
import unittest
import zipfile
from email.message import EmailMessage
from email.policy import SMTP
from pathlib import Path
from unittest.mock import patch

mail = runpy.run_path(str(Path(__file__).resolve().parents[2]/'crates/app/src/services/newsroom/inbox.py'))
parse = mail['parse']
sender = "editor@example.org"

def message(subject='[Новость] Пример', body='Исходный текст', subtype='plain'):
    m = EmailMessage(policy=SMTP)
    m['From']=sender
    m['Subject']=subject
    m['Message-ID']='<1@example.org>'
    m.set_content(body,subtype=subtype)
    return m

def read(m, trust=True, allowed=(sender,)):
    with patch.dict(parse.__globals__,trusted=lambda *_:trust):
        return parse(m.as_bytes(),allowed,('txt','md','pdf','docx'))

class Mail(unittest.TestCase):
    def test_delivery_metadata_read_only(self):
        raw=message('[Без правок] Склад').as_bytes()
        poll=mail['poll']
        params=dict(host='mail.master83.ru',password='dummy',senders=sender,formats='txt md',
                    days=1,validity=3,last=1,idle=0)
        with patch.object(mail['imaplib'],'IMAP4_SSL') as connect, \
                patch.dict(poll.__globals__,trusted=lambda *_:{'signed_at':123}):
            imap=connect.return_value.__enter__.return_value
            imap.select.return_value=('OK',[])
            imap.response.return_value=('UIDVALIDITY',[b'3'])
            imap.uid.side_effect=[('OK',[b'2 3']),('OK',[(b'2 (INTERNALDATE "30-Dec-2026 13:00:00 +0300"',raw)]),
                                  ('OK',[(b'3 (RFC822.SIZE 500',raw)])]
            first,second=poll(params)['rows']
            imap.select.assert_called_once_with('INBOX',readonly=True)
            self.assertIn('BODY.PEEK[]',imap.uid.call_args.args[2])
            self.assertIn('INTERNALDATE',imap.uid.call_args.args[2])
            self.assertEqual(first['received_at'],int(mail['dt'].datetime(2026,12,30,10,tzinfo=mail['dt'].timezone.utc).timestamp()))
            self.assertIsNone(second['received_at'])
            self.assertEqual(first['signed_at'],123)
            self.assertEqual(first['subject'],'Склад')

    def test_release_envelope(self):
        m=message('[Без правок] Склад')
        m['To']=mail['BOX']
        m['Date']='Wed, 30 Dec 2026 10:00:00 +0000'
        signed={'from','to','subject','date'}
        stamp=mail['release_time'](m,signed,{})
        self.assertIsInstance(stamp,int)
        for key in signed:
            self.assertIsNone(mail['release_time'](m,signed-{key},{}))
        self.assertIsNone(mail['release_time'](m,signed,{'t':'1'}))
        m.replace_header('To','elsewhere@example.org')
        self.assertIsNone(mail['release_time'](m,signed,{}))
        m.set_raw('To',mail['BOX'])
        self.assertIsNone(mail['release_time'](m,signed,{}))

    def test_release_duplicate_and_ambiguous_title(self):
        stamp={'signed_at':123}
        m=message('[Без правок] Склад')
        first=read(m,stamp)
        self.assertEqual(first['signed_at'],123)
        m.replace_header('Message-ID','<2@example.org>')
        second=read(m,stamp)
        self.assertNotEqual(first['key'],second['key'])
        self.assertEqual(first['copy_digest'],second['copy_digest'])
        m.set_content('Другое содержание')
        self.assertNotEqual(first['copy_digest'],read(m,stamp)['copy_digest'])
        for title in ('','[Обзор] Склад','Я'*161):
            self.assertIsNone(read(message('[Без правок] '+title),stamp)['signed_at'])
        for tag in ('Новость','Готово','Статья','Доработать','Обзор'):
            self.assertNotIn('signed_at',read(message(f'[{tag}] Склад'),stamp))

    def test_title_and_named_cover(self):
        m=message('[БЕЗ ПРАВОК]   Тарифы и сроки', 'Не заменяет документ')
        m.add_attachment(b'## Markdown',maintype='application',subtype='octet-stream',filename='article.md')
        m.add_attachment(b'\xff\xd8\xffother',maintype='image',subtype='jpeg',filename='photo.jpg')
        m.add_attachment(b'\x89PNG\r\n\x1a\ncover',maintype='application',subtype='octet-stream',filename='Обложка.PNG')
        r=read(m)
        self.assertEqual((r['kind'],r['subject'],r['files'][0]['text']),('copy','Тарифы и сроки','## Markdown'))
        self.assertEqual(base64.b64decode(r['art'])[8:],b'cover')
        self.assertFalse(r['art_inline'])
    def test_inline(self):
        m=message('[Без правок] Склад')
        m.add_alternative('<p>Текст</p><img src="cid:test@org"><img src="cid:signature"><img src="https://track.example.com/img">',subtype='html')
        alt=m.get_payload()[1]
        alt.add_related(b'\xff\xd8\xff'+b'a'*8000,maintype='image',subtype='jpeg',cid='<test@org>',disposition='inline',filename='photo.jpg')
        alt.add_related(b'\x89PNG\r\n\x1a\nicon',maintype='image',subtype='png',cid='<signature>')
        r=read(m)
        self.assertEqual(r['subject'],'Склад')
        self.assertTrue(r['art_inline'])
        self.assertEqual(len(base64.b64decode(r['art'])),8003)
        self.assertEqual(r['links'],[])
        m.add_attachment(b'xxxxftypavifA',maintype='image',subtype='avif',filename='file.avif')
        r=read(m)
        self.assertFalse(r['art_inline'])
        self.assertEqual(base64.b64decode(r['art']),b'xxxxftypavifA')
    def test_data_image_and_remote(self):
        png=b'\x89PNG\r\n\x1a\n'+b'a'*1800
        data=base64.b64encode(png).decode()
        r=read(message(body=f'<p>Текст</p><img src="data:image/png;base64,{data}">',subtype='html'))
        self.assertEqual(r['art'],data)
        self.assertEqual(r['body'],'Текст')
        self.assertNotIn('art',read(message(body='<img src="https://example.org/i">',subtype='html')))
    def test_ambiguous_or_invalid(self):
        m=message()
        for name in ('1','2'):
            m.add_attachment(b'\xff\xd8\xff'+name.encode(),maintype='image',subtype='jpeg',filename=name+'.jpg')
        self.assertEqual(read(m)['error'],'cover')
        m=message()
        m.add_attachment(b'<svg/>',maintype='image',subtype='jpeg',filename='cover.jpg')
        self.assertEqual(read(m)['error'],'cover')
        self.assertEqual(read(m,False)['error'],'signature')
    def test_from(self):
        self.assertIsNone(read(message(),allowed=()))
        self.assertEqual(read(message(),False)['error'],'signature')
        m=message()
        m['Auto-Submitted']='auto-replied'
        self.assertIsNone(read(m))
    def test_html(self):
        r=read(message(body='<p>Текст 🛃</p><script>hidden</script><a href="https://example.org/a">ссылка</a>',subtype='html'))
        self.assertNotIn('hidden',r['body'])
        self.assertIn('🛃',r['body'])
        self.assertEqual(r['links'],['https://example.org/a'])
    def test_copy(self):
        m=message('[Без правок] Новость')
        m.add_attachment('## Описание'.encode(),maintype='application',subtype='octet-stream',filename='новость.MD')
        r=read(m)
        self.assertEqual((r['kind'],r['files'][0]['text']),('copy','## Описание'))
        m.add_attachment(b'2',maintype='application',subtype='octet-stream',filename='two.txt')
        self.assertEqual(read(m)['error'],'attachment')
    def test_docx(self):
        buf=io.BytesIO()
        with zipfile.ZipFile(buf,'w') as z:
            z.writestr('word/document.xml','<d><p><t>Текст</t><t> статьи</t></p></d>')
        m=message('[Доработать] Новость')
        m.add_attachment(buf.getvalue(),maintype='application',subtype='octet-stream',filename='news.docx')
        r=read(m)
        self.assertEqual((r['kind'],r['files'][0]['text']),('edit','Текст статьи'))
    def test_refuse(self):
        for ext in ('exe','docx','pdf','docm'):
            m=message()
            m.add_attachment(b'broken',maintype='application',subtype='octet-stream',filename='x.'+ext)
            self.assertEqual(read(m)['error'],'attachment')
        self.assertEqual(read(message(body='a'*30001))['error'],'attachment')
    def test_delivery(self):
        m=message()
        first=read(m)
        m['Received']='second hop'
        self.assertEqual(first['key'],read(m)['key'])
        self.assertNotEqual(first['key'],read(message(body='Другой материал'))['key'])
    def test_kinds(self):
        for label,kind in mail['KINDS'].items():
            self.assertEqual(read(message(f'[{label.upper()}] Пример'))['kind'],kind)
        self.assertEqual(read(message('Вопрос'))['kind'],'auto')
if __name__=='__main__':
    unittest.main()
