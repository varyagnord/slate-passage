const assert = require('node:assert/strict');
const {chromium}=require('playwright');
const fixture = `<!doctype html><meta charset="utf-8"><form>
<textarea id="product-html" name="description" required data-editor-kind="html"></textarea>
<textarea name="reply" maxlength="60" data-editor-kind="compact"></textarea>
<textarea name="article" data-editor-kind="markdown"></textarea>
<textarea name="old" data-editor-kind="html">&lt;details&gt;Содержание&lt;/details&gt;</textarea>
</form><script src="/writing-loader.js" data-symbols="/symbols.min.js" data-writing-package="/writing.min.js"
data-writing-key="${'12'.repeat(32)}" data-writing-style="/writing.css"></script>`;
(async()=>{
 const browser=await chromium.launch({executablePath:process.env.CHROME});
 try{
  const page=await browser.newPage({viewport:{width:1250,height:1800}});
  let locale='ru';
  const failures=[];let dictionaries=0;
  page.setDefaultTimeout(5000);
  page.on('pageerror',err=>failures.push(err.message));
  await page.route('**/*',r=>{
    const url=new URL(r.request().url());
    if(url.pathname==='/symbols.min.js')dictionaries++;
    if(url.origin==='http://localhost:9000'){
      if(url.pathname==='/')return r.fulfill({contentType:'text/html',body:fixture.replace('/symbols.min.js',locale==='ru'?'/symbols.min.js':'/symbols-'+locale+'.min.js')});
      if(url.pathname==='/symbols-'+locale+'.min.js'||['/symbols.min.js','/writing.min.js','/writing-loader.js','/writing.css'].includes(url.pathname))
        return r.fulfill({path:'crates/templates/static/'+(url.pathname.endsWith('.css')?'css':'js')+url.pathname});
    }
    failures.push(url.origin); return r.abort();
  });
  await page.goto('http://localhost:9000/');
  const box=i=>page.locator('.mw').nth(i);
  const doc=i=>box(i).locator('.mw-doc');
  const field=i=>page.locator('textarea').nth(i);
  const click=(i,label)=>box(i).locator('.mw-bar [aria-label="'+label+'"]').click();
  const picker=page.locator('.ms-picker');
  const face=i=>click(i,'Эмодзи и символы');
  const search=picker.locator('input');
  await doc(1).click();
  assert.equal(dictionaries,0);
  await page.keyboard.insertText('Установили');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('Проверили');
  await page.keyboard.press('Control+a');
  for(let i=0;i<2;i++){
    await face(1);
    await picker.getByText('✅ Отметить строки').click();
    assert.equal(await field(1).inputValue(),'✅ Установили\n\n✅ Проверили');
  }
  await doc(1).click();
  await page.keyboard.press('Control+a');
  await page.keyboard.insertText(':огонь');
  await page.keyboard.press('Enter');
  assert.equal(await field(1).inputValue(),'🔥');
  await face(1);
  await search.fill('жираф');
  await picker.getByText('🦒',{exact:true}).first().waitFor();
  assert.equal(dictionaries,1);
  await search.fill('rocket');
  await picker.getByText('🚀',{exact:true}).first().click();
  assert.equal(await field(1).inputValue(),'🔥🚀');
  await face(1);
  await search.fill('галочка');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  assert.equal(await field(1).inputValue(),'🔥🚀✅');
  await page.setViewportSize({width:320,height:680});
  await face(1);
  await picker.getByText('Символы',{exact:true}).click();
  // Typography signs remain available in addition to the shortcuts.
  await picker.getByText('₽',{exact:true}).click();
  assert.equal(await field(1).inputValue(),'🔥🚀✅₽');
  await page.setViewportSize({width:1250,height:1800});
  await doc(1).click();
  await page.keyboard.press('Control+a');
  await page.keyboard.insertText('Первый');
  await click(1,'Список');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('Второй');
  await page.keyboard.press('Control+a');
  await face(1);
  await picker.getByText('✅ Отметить строки').click();
  assert.deepEqual(await doc(1).locator('li').allTextContents(),['✅ Первый','✅ Второй']);
  await doc(2).click();
  await page.keyboard.insertText('/совет');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('Тест');
  assert.match(await field(2).inputValue(),/^> .*Совет[\s\S]*> Тест/);
  await page.reload();
  await face(0);
  await picker.getByText('💡 Совет').click();
  await page.waitForFunction(()=>document.querySelector('.mw-doc')===document.activeElement);
  await page.keyboard.insertText('Пример');
  assert.match(await field(0).inputValue(),/<blockquote>.*Совет.*Пример.*<\/blockquote>/);
  await page.reload();
  await doc(0).click();
  await page.keyboard.insertText('Совместимость');
  await click(0,'Заголовок');
  assert.match(await field(0).inputValue(),/^<h2>Совместимость<\/h2>/);
  await click(0,'Таблица');
  assert.match(await field(0).inputValue(),/<table>/);
  await doc(1).click();
  await page.keyboard.insertText('Пример');
  await page.keyboard.press('Control+a');
  await click(1,'Жирный');
  assert.equal(await field(1).inputValue(),'**Пример**');
  async function paste(i,type,value){
    await doc(i).evaluate((el,[type,value])=>{
      const data=new DataTransfer();data.setData(type,value);
      el.dispatchEvent(new ClipboardEvent('paste',{bubbles:true,cancelable:true,clipboardData:data}));
    },[type,value]);
  }
  await page.keyboard.press('Control+a');
  await paste(1,'text/plain','https://example.org/');
  assert.match(await field(1).inputValue(),/Пример.*https:\/\/example.org/);
  await page.keyboard.press('Control+a');
  await paste(1,'text/html','<img src="https://invalid.invalid/pixel"><a href="javascript:0">Документ</a>');
  assert.doesNotMatch(await field(1).inputValue(),/javascript:|pixel/);
  assert.match(await field(1).inputValue(),/Документ/);
  await page.keyboard.insertText('а'.repeat(80));
  assert.equal(await field(1).evaluate(t=>t.validity.valid),false);
  await doc(2).click();
  await page.keyboard.insertText('/php');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('echo 42;');
  assert.match(await field(2).inputValue(),/\x60{3}php\necho 42;/);
  assert(await field(3).isVisible());
  assert.equal(await field(3).inputValue(),'<details>Содержание</details>');
  await page.waitForFunction(()=>Object.keys(sessionStorage).some(k=>k.startsWith('miro-edit:')));
  assert.doesNotMatch(await page.evaluate(()=>JSON.stringify(sessionStorage)),/Совместимость|Пример|Документ/);
  await page.reload();
  await page.getByText('Восстановить',{exact:true}).click();
  assert.match(await field(0).inputValue(),/Совместимость/);
  await page.evaluate(()=>{
    document.querySelector('form').reset();
    document.dispatchEvent(new CustomEvent('htmx:after:swap'));
  });
  await page.waitForFunction(()=>!document.querySelector('.mw-doc').textContent);
  assert.equal(await page.locator('.mw').count(),4);
  for(locale of 'ru en de es fr uk kk be uz az hy ka ro sr'.split(' ')){
    await page.reload();
    await face(1);
    const annotations=require('node:fs').readFileSync('node_modules/cldr-annotations-full/annotations/'+locale+'/annotations.json','utf8');
    const labels=JSON.parse(annotations).annotations.annotations;
    for(const glyph of ['✅','💵','₽','$']){
      const title=glyph+' '+labels[glyph].tts[0];
      await picker.getByTitle(title,{exact:true}).first().waitFor();
      assert.equal(await picker.getByTitle(title,{exact:true}).first().getAttribute('aria-label'),title);
    }
    assert(await picker.locator('.ms-body > :last-child').evaluate(el=>el.classList.contains('ms-tools')));
    for(const width of [320,360,1280]){
      await page.setViewportSize({width,height:840});
      const tops=await picker.locator('.ms-grid').first().evaluate(grid=>[...grid.children].slice(-3).map(el=>el.offsetTop));
      assert.equal(new Set(tops).size,1);
    }
    await picker.getByText('💵',{exact:true}).first().click();
    assert.equal(await field(1).inputValue(),'💵');
  }
  assert.deepEqual(failures,[]);
  console.log('PASS emoji, selected checklist, symbols, callouts, HTML, table, compact, link, paste, limits, slash code, legacy, recovery, reset, HTMX');
 }finally{await browser.close()}
})()
