const assert = require('node:assert/strict');
const {chromium}=require('playwright');
const fixture=`<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<form action="/module/example/reviews/1/reply"><textarea name="reply" data-editor-kind="compact"></textarea></form>
<form data-thread-compose><div data-seller-toolbar></div><textarea name="body" data-editor-kind="compact"></textarea></form>
<form><textarea id="product-html" data-editor-kind="html"></textarea></form>
<form><textarea data-forum-textarea data-editor-kind="markdown"></textarea></form>
<script src="/module-cards.min.js"></script><script src="/writing-loader.js" data-symbols="/symbols-en.min.js" data-writing-package="/writing.min.js" data-writing-style="/writing.css"></script>`;
(async()=>{
 const browser=await chromium.launch({executablePath:process.env.CHROME});
 try{
  const page=await browser.newPage({viewport:{width:360,height:1600},reducedMotion:'reduce'});
  const errors=[], sent=[];
  page.setDefaultTimeout(4500);
  page.on('pageerror',err=>errors.push(err.message));
  await page.route('**/*',r=>{
    const url=new URL(r.request().url());
    if(url.origin!=='http://localhost:9000')return r.abort();
    if(url.pathname==='/')return r.fulfill({contentType:'text/html',body:fixture});
    if(['/module-cards.min.js','/writing.min.js','/writing-loader.js','/writing.css'].includes(url.pathname))
      return r.fulfill({path:'crates/templates/static/'+(url.pathname.endsWith('.css')?'css':'js')+url.pathname});
    if(url.pathname==='/api/v1/writing/compose'){
      sent.push(r.request().postDataJSON());
      return r.fulfill({contentType:'application/x-ndjson',body:'{"delta":"Help "}\n{"delta":"<img src=x>"}\n{"done":true}\n'})
    }
    if(url.pathname==='/api/v1/catalog/cards')return r.fulfill({json:[{slug:'../x',title:'bad'},{id:'00000000-1111-2222-3333-444444444444',slug:'test',title:'Test module',price:49000}]});
    return r.abort()
  });
  await page.goto('http://localhost:9000/');
  const box=i=>page.locator('.mw').nth(i);
  const doc=i=>box(i).locator('.mw-doc');
  const tool=(i,t)=>box(i).locator('[data-tool='+t+']').click();
  await doc(0).click();
  assert.equal(await page.locator('.mw-reactions').count(),3);
  assert.match(await box(0).locator('.mw-reactions button').first().getAttribute('title'),/smil/i);
  await tool(0,'templates');await page.locator('dialog[open] .mw-options button').first().click();
  assert.match(await doc(0).innerText(),/PHP/);
  await doc(1).click();await page.keyboard.insertText('PRIVATE TEXT');
  await tool(1,'ai');
  await page.locator('dialog[open] textarea').fill('PUBLIC NOTES');
  await page.locator('dialog[open] .mw-actions button').click();
  await page.locator('dialog[open] .mw-apply').waitFor();
  assert.deepEqual(sent,[{operation:'reply',text:'PUBLIC NOTES',private:false}]);
  assert.equal(await doc(1).innerText(),'PRIVATE TEXT');
  await page.keyboard.press('Escape');
  await doc(2).click();await page.keyboard.insertText('Description');
  await tool(2,'ai');await page.locator('dialog[open] .mw-actions button').first().click();
  await page.locator('dialog[open] .mw-apply').click();
  assert.equal(await doc(2).innerText(),'Help <img src=x>');
  assert.equal(await doc(2).locator('img').count(),0);
  await doc(3).click();await page.keyboard.insertText('Link');
  await tool(3,'module');await page.locator('dialog[open] input').fill('test');
  await page.locator('dialog[open] [data-format=link]').click();
  assert.equal(await doc(3).locator('a').getAttribute('href'),'http://localhost:9000/en/module/test');
  for(const key of ['Escape','close','outside']){
    await tool(3,'module');await page.locator('dialog[open] input').fill('abc');
    if(key==='close')await page.locator('dialog[open] header button').click();
    else if(key==='outside')await page.mouse.click(1,1);
    else await page.keyboard.press(key);
    await page.waitForFunction(()=>document.activeElement?.classList.contains('mw-doc'));
    await page.keyboard.type('ok');
    assert.match(await doc(3).innerText(),/ok/);
  }
  await page.keyboard.type(' /mod');await page.locator('dialog[open] [data-format=card]').waitFor();
  await page.keyboard.press('Enter');await doc(3).locator('.mc-link').waitFor();
  const raw=()=>page.locator('[data-forum-textarea]').inputValue();
  assert.match(await raw(),/module-ref.*#card/);assert.doesNotMatch(await raw(),/49000|\/mod /);
  await box(3).locator('.mw-source').evaluate(b=>b.click());
  await box(3).locator('.mw-source').evaluate(b=>b.click());
  await doc(3).locator('.mc-link').waitFor();
  await doc(3).locator('.mc-controls button').first().click();assert.match(await raw(),/#chip/);
  await doc(3).locator('.mc-edit').hover();
  await doc(3).locator('.mc-controls button').last().click();assert.doesNotMatch(await raw(),/module-ref/);
  await doc(1).click();await page.keyboard.press('End');
  await doc(1).evaluate(d=>{const data=new DataTransfer();data.setData('text/plain',location.origin+'/module/test');d.dispatchEvent(new ClipboardEvent('paste',{clipboardData:data,bubbles:true,cancelable:true}))});
  await doc(1).locator('.mc-link').waitFor();
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),360);
  await doc(0).click();await page.keyboard.press('End');
  await page.keyboard.type(' #te');
  await page.locator('dialog[open] [data-format=card]').waitFor();
  assert.equal(await page.locator('dialog[open] input').inputValue(),'te');
  await page.keyboard.press('ArrowDown');await page.keyboard.press('Shift+Enter');
  await doc(0).locator('.mc-chip .mc-link').waitFor();
  await page.evaluate(()=>{
    const holder=document.createElement('section');holder.id='examples';
    for(let i=0;i<3;i++){
      const a=document.createElement('a');a.textContent='▣';a.href='/module-ref/00000000-1111-2222-3333-444444444444#card';
      const p=document.createElement('p');p.append(a);holder.append(p)
    }
    document.body.append(holder)
  });
  await page.waitForFunction(()=>document.querySelectorAll('#examples .mc-group:first-child .mc-link').length===3);
  assert.equal(await page.locator('#examples .mc-group').count(),1);
  await page.evaluate(()=>document.querySelector('#examples').remove());
  console.log('PASS #, Shift-Enter and adjacent cards');
  // Copy editing must never serialize embedded objects into the model prompt.
  const input=page.locator('[data-thread-compose] textarea[name=body]');
  // Tiptap schedules commands.focus() on the next frame. Wait for the
  // contenteditable itself before sending shortcuts under CPU load.
  await doc(1).focus();
  await page.waitForFunction(()=>document.activeElement?.matches('[data-thread-compose] .mw-doc'));
  await page.keyboard.press('Control+End');
  await page.keyboard.press('Enter');
  await page.keyboard.press('Control+b');
  await page.keyboard.insertText('Important');
  await page.keyboard.press('Control+b');
  await page.keyboard.press('Enter');
  await page.keyboard.insertText('After');
  const before=await input.inputValue();
  assert.match(before,/module-ref/);
  const spans=await input.evaluate(f=>{
    const edit=f.miro.editableRange();
    if(!edit.apply(edit.parts.map(t=>t.toUpperCase())))throw Error('Rejected a valid edit');
    return edit.parts
  });
  assert.deepEqual(spans,['PRIVATE TEXT','Important','After']);
  assert.equal(await input.inputValue(),before.replace('Important','IMPORTANT').replace('After','AFTER'));
  assert.equal(await doc(1).locator('strong').last().innerText(),'IMPORTANT');
  await page.keyboard.press('Control+z');
  assert.equal(await input.inputValue(),before);
  await doc(1).evaluate(d=>{
    const t=Array.from(d.querySelectorAll('strong')).at(-1).firstChild;
    window.getSelection().setBaseAndExtent(t,0,t,t.length)
  });
  await page.waitForFunction(()=>document.querySelector('[data-thread-compose] textarea').miro.editableRange()?.text==='Important');
  assert.equal(await input.evaluate(f=>{
    const edit=f.miro.editableRange();
    f.miro.insertText('Changed');
    return edit.apply(['Stale'])
  }),false);
  assert.match(await input.inputValue(),/Changed/);
  console.log('PASS formatted DM, module position, one undo, explicit selection and stale result');
  // Switching to an author conversation must use its private endpoint,
  // preserve a structured draft and reject a reply after a new message.
  await input.evaluate(f=>{
    f.form.dataset.sellerAssist='';
    f.form.dataset.assistant='/seller/messages/example/assist';
    f.form.dataset.moduleTitle='IndexNow';
    f.form.dataset.moduleDocsUrl='https://docs.example/indexnow';
    f.form.insertAdjacentHTML('beforeend','<ul id="thread-messages"><li data-message-id="old"></li></ul>')
  });
  const calls=[];
  await page.route('**/seller/messages/example/assist',r=>{
    calls.push(r.request().postDataJSON());
    return r.fulfill({json:{engine:'private',text:calls.length===4?'Suggestion <img src=x> Continuation':'Suggestion <img src=x>',sources:[
      {title:'Guide',url:'https://docs.example/indexnow/config'},
      {title:'Other',url:'https://docs.example/other/config'}
    ]}})
  });
  const saved=await input.inputValue();
  await tool(1,'ai');
  await page.locator('.mw-reply-draft').waitFor();
  assert.equal(calls[0].operation,'draft_support');
  assert.doesNotMatch(calls[0].text,/module-ref/);
  assert.equal(await page.locator('.mw-reply-links a').count(),1);
  await page.locator('#thread-messages li').evaluate(el=>el.dataset.messageId='new');
  await page.locator('dialog[open] .mw-apply').click();
  assert.equal(await input.inputValue(),saved);
  await page.keyboard.press('Escape');
  await tool(1,'ai');
  await page.locator('dialog[open] .mw-apply').click();
  assert.equal(await doc(1).locator('img[src=x]').count(),0);
  assert.match(await doc(1).innerText(),/Suggestion <img src=x>/);
  assert.match(await input.inputValue(),/module-ref/);
  await input.evaluate(f=>f.miro.focus());
  await page.keyboard.press('Control+a');await page.keyboard.press('Backspace');
  await tool(1,'ai');
  await page.locator('dialog[open] .mw-apply').click();
  assert.equal(await doc(1).innerText(),'Suggestion <img src=x>');
  await tool(1,'ai');
  await page.locator('.mw-reply-draft').waitFor();
  assert.equal(await page.locator('.mw-reply-draft').inputValue(),'Continuation');
  await page.keyboard.press('Escape');
  console.log('PASS private author draft, stale conversation, scoped docs and append');
  assert.deepEqual(errors,[]);
  console.log('PASS templates, localized reaction strip, AI isolation, preview, text-only output and safe module links');
 }finally{await browser.close()}
})().catch(err=>{console.error(err);process.exit(1)});
