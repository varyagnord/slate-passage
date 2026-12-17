const assert = require('node:assert/strict');
const {chromium}=require('playwright');
const fixture=`<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<form action="/module/example/reviews/1/reply"><textarea name="reply" data-editor-kind="compact"></textarea></form>
<form data-thread-compose><div data-seller-toolbar></div><textarea name="body" data-editor-kind="compact"></textarea></form>
<form><textarea id="product-html" data-editor-kind="html"></textarea></form>
<form><textarea data-forum-textarea data-editor-kind="markdown"></textarea></form>
<script src="/writing-loader.js" data-symbols="/symbols-en.min.js" data-writing-package="/writing.min.js" data-writing-style="/writing.css"></script>`;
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
    if(['/writing.min.js','/writing-loader.js','/writing.css'].includes(url.pathname))
      return r.fulfill({path:'crates/templates/static/'+(url.pathname.endsWith('.css')?'css':'js')+url.pathname});
    if(url.pathname==='/api/v1/writing/compose'){
      sent.push(r.request().postDataJSON());
      return r.fulfill({contentType:'application/x-ndjson',body:'{"delta":"Help "}\n{"delta":"<img src=x>"}\n{"done":true}\n'})
    }
    if(url.pathname==='/api/v1/catalog/suggestions')return r.fulfill({json:[{slug:'../x',title:'bad'},{slug:'test',title:'Test module'}]});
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
  await page.locator('dialog[open] .mw-options button').click();
  assert.equal(await doc(3).locator('a').getAttribute('href'),'http://localhost:9000/en/module/test');
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),360);
  assert.deepEqual(errors,[]);
  console.log('PASS templates, localized reaction strip, AI isolation, preview, text-only output and safe module links');
 }finally{await browser.close()}
})().catch(err=>{console.error(err);process.exit(1)});
