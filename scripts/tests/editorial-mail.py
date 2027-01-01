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
    def test_section_is_separate_from_task(self):
        for prefix,kind,section in [
            ('[Без правок]','copy','blog'),
            ('[Без правок] [Новость]','copy','news'),
            ('[БЕЗ ПРАВОК][ новость ]','copy','news'),
            ('[Без правок] [Блог]','copy','blog'),
            ('[Доработать] [Новость]','edit','news'),
            ('[Готово]','edit','blog'),
            ('[Статья]','article','blog'),
            ('[Новость]','news','news'),
            ('[Обзор][Новость]','review','news'),
            ('','auto','blog'),
        ]:
            with self.subTest(prefix=prefix):
                data=read(message(prefix+' Заголовок [Новость]'),{'signed_at':123})
                self.assertEqual((data['kind'],data['destination'],data['subject']),(kind,section,'Заголовок [Новость]'))
                self.assertEqual(data.get('signed_at'),123 if kind=='copy' else None)
        for title in ('[Новость]','[Новость][Блог] Тема','[Блог] [Другое] Тема','[Новость] [ Склад'):
            self.assertIsNone(read(message('[Без правок] '+title),{'signed_at':123})['signed_at'])
        # Changing the requested section is not permission to re-publish an identical copy.
        a,b=[read(message('[Без правок] '+prefix+'Заголовок'),{'signed_at':123}) for prefix in ('','[Новость] ')]
        self.assertEqual(a['copy_digest'],b['copy_digest'])
        self.assertNotEqual(a['key'],b['key'])

    def test_rich_alternative_and_layout(self):
        m=message('[Без правок] [Новость] Тема','Плоский вариант')
        m.add_alternative("""<html><table role="presentation"><tr><td>
        <h2>📌 Разбор</h2><p>Первый <b>абзац</b> и <em>курсив</em>.</p>
        <div>Второй<br>перенос</div><ol start="3" _next="ignored">
        <li>Один</li>
        <li>Два</li></ol><blockquote>Совет</blockquote>
        <table><thead><tr><th>Товар</th><th>Цена</th><th>Итог</th></tr></thead>
        <tbody><tr><td>A|B</td><td></td><td style="font-weight: 700">5 ₽</td></tr></tbody></table>
        </td></tr></table></html>""",subtype='html')
        text=read(m)['body']
        for frag in ('## 📌 Разбор','Первый **абзац** и *курсив*.','\n\nВторой  \nперенос','3. Один\n4. Два','> Совет',
                     '| Товар | Цена | Итог |\n| --- | --- | --- |','| A\\|B |  | **5 ₽** |'):
            self.assertIn(frag,text)
        self.assertNotIn('Плоский',text)
        m=message()
        m.add_alternative('<html><div><br></div></html>',subtype='html')
        self.assertEqual(read(m)['body'],'Исходный текст')

    def test_rich_styles_links_and_limits(self):
        html="""<p><span style="font-weight: bold">Жирный</span> <span style="font-style: italic !important">Курсив</span></p>
        <p><a href="https://example.org/a?x=1&amp;y=2">Описание</a></p>
        <div hidden><a href="https://example.org/hidden">Скрыто</a></div>
        <p style="display:none">Скрыто</p><p><a href="data:text/plain,abc">Текст</a></p>
        <pre><code>one &lt; two\nthree</code></pre>"""
        row=read(message(body=html,subtype='html'))
        self.assertIn('**Жирный** *Курсив*',row['body'])
        self.assertIn('one < two\nthree',row['body'])
        self.assertNotIn('Скрыто',row['body'])
        self.assertNotIn('data:',row['body'])
        self.assertEqual(row['links'],['https://example.org/a?x=1&y=2'])
        for bad in ['<div>'*82+'too deep','<table><tr>'+'<td>A</td>'*65+'</tr></table>']:
            self.assertEqual(read(message(body=bad,subtype='html'))['error'],'attachment')
        data=base64.b64encode(b'\x89PNG\r\n\x1a\n'+b'x'*400000).decode()
        r=read(message(body=f'<p><b>Фото</b></p><img src="data:image/png;base64,{data}">',subtype='html'))
        self.assertEqual((r['body'],r['art']),('**Фото**',data))

    def test_webmail_literal_markdown_with_flat_alternative(self):
        m=message('[Без правок] Тема','Заголовок Список Цена')
        m.add_alternative("""<div><div><img alt="Картинка"><br>**Тема**<br><br>Текст *курсивом* и <b>жирным</b>.<br><br>&gt; Цитата<br><br>**Список**<br>• **Один**<br>• Второй<br><br>| Товар | Цена |<br>| --- | ---: |<br>| Чай | 20 |</div></div>""",subtype='html')
        parsed=read(m,{'signed_at':123})
        self.assertEqual(parsed['body'], '**Тема**\n\nТекст *курсивом* и **жирным**.\n\n> Цитата\n\n**Список**\n- **Один**\n- Второй\n\n| Товар | Цена |\n| --- | ---: |\n| Чай | 20 |')
        self.assertEqual(read(m,{'signed_at':123})['key'],parsed['key'])
        self.assertEqual(read(m,False),{'error':'signature'})

    def test_source_body_attachment_and_alternatives(self):
        source="## Статья\n\n*Курсив* и ~~старое~~[^1].\n\n[^1]: Примечание."
        for subtype in ('plain','markdown'):
            self.assertEqual(read(message(body=source,subtype=subtype))['body'],source)
        m=message(body='Запасной вариант')
        m.add_alternative(source,subtype='markdown')
        m.add_alternative('<b>Другой вариант</b>',subtype='html')
        self.assertEqual(read(m)['body'],source)
        for ext in ('md','markdown','txt'):
            m=message('[Без правок] Статья','Комментарии')
            m.add_attachment(source,subtype='markdown',filename='статья.'+ext)
            self.assertEqual(read(m)['files'][0]['text'],source)
            self.assertEqual(read(m)['body'],'Комментарии')
        with patch.dict(parse.__globals__,trusted=lambda *_:True):
            self.assertEqual(parse(m.as_bytes(),[sender],[])['error'],'attachment')

    def test_webmail_blocks_code_and_escapes(self):
        lines=['## Тема','','&gt; [!NOTE]','&gt; Аннотация[^1].','','- [x] Есть','- [ ] Нет','','| А | Б |','| :--- | ---: |','| 1 | 2 |','','[^1]: Подробности.']
        text=read(message(body=''.join('<div>'+(s or '<br>')+'</div>' for s in lines),subtype='html'))['body']
        self.assertEqual(text,'\n'.join(lines).replace('&gt;','>'))
        code="```python\n• **литерал**\n```\n• Пункт\n\\*буквально\\*"
        for subtype in ('plain','html'):
            raw=code if subtype=='plain' else code.replace('\n','<br>')
            self.assertEqual(read(message(body=raw,subtype=subtype))['body'],code.replace('• Пункт','- Пункт'))

    def test_webmail_hidden_content_auto_links_and_rich_text(self):
        text=read(message(body='''<div>**Пример** [документ](<a href="https://example.org/a_b">https://example.org/a_b</a>)<br><span hidden>скрыто</span>&lt;script&gt;пример&lt;/script&gt;<br><a href="data:text/html,test">слово</a></div>''',subtype='html'))['body']
        self.assertIn('[документ](https://example.org/a_b)',text)
        for literal in ('<script>','скрыто','data:'):
            self.assertNotIn(literal,text)
        literal=read(message(body='<p>имя_файла [1] #42</p><div hidden>**текст**</div>',subtype='html'))
        self.assertIn(r'имя\_файла \[1\] \#42',literal['body'])

    def test_formatted_docx(self):
        buf=io.BytesIO()
        xml="""<w:document xmlns:w="urn:test"><w:body>
        <w:p><w:pPr><w:pStyle w:val="Heading2"/></w:pPr><w:r><w:t>Оглавление</w:t></w:r></w:p>
        <w:p><w:r><w:rPr><w:b/></w:rPr><w:t>Текст</w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t> статьи</w:t></w:r></w:p>
        <w:tbl><w:tr><w:tc><w:p><w:r><w:t>Цена</w:t></w:r></w:p></w:tc></w:tr>
        <w:tr><w:tc><w:p><w:r><w:t>2 ₽</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body></w:document>"""
        with zipfile.ZipFile(buf,'w') as z:
            z.writestr('word/document.xml',xml)
        m=message('[Без правок] [Новость] Новость')
        m.add_attachment(buf.getvalue(),maintype='application',subtype='octet-stream',filename='статья.docx')
        self.assertEqual(read(m)['files'][0]['text'],'## Оглавление\n\n**Текст** *статьи*\n\n| Цена |\n| --- |\n| 2 ₽ |')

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
