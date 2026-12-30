"""Offline MIME fixtures only. The real Yandex DKIM path is tested separately."""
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
