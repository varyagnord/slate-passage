// Disposable basket-postgres.py fixture only. Never send these probes to a live shop.
const {chromium}=require('playwright');
const assert=require('node:assert/strict');
(async()=>{
 const [site,cookies,id]=JSON.parse(require('node:fs').readFileSync(0,'utf8'));
 assert.match(site,/^http:\/\/localhost:\d+$/);
 const browser=await chromium.launch({executablePath:process.env.CHROME});
 try{
  const c=await browser.newContext({viewport:{width:390,height:844},reducedMotion:'reduce'});
  await c.addCookies(Object.entries(cookies).map(([name,value])=>({name,value,url:site})));
  const page=await c.newPage(),errors=[];
  page.setDefaultTimeout(7500);
  page.on('pageerror',err=>errors.push(err.message));
  await page.route('**/*',r=>r.request().url().startsWith(site+'/')?r.continue():r.abort());
  const endpoint=site+'/messages/module/'+id;
  await page.goto(endpoint);
  const doc=page.locator('.mw-doc').first(),open=()=>page.locator('[data-tool=module]').first().click();
  await doc.click();await page.keyboard.type('Test');await open();
  await page.locator('dialog[open] input').fill('IndexNow');
  await page.locator('dialog[open] header button').click();
  await page.keyboard.type('ing');
  assert.equal(await doc.innerText(),'Testing');
  await open();await page.locator('dialog[open] .mc-row button').first().click();
  assert.match(await page.locator('#message-body').inputValue(),/module-ref.*#card/);
  await page.locator('.dm-send input[type=file]').setInputFiles({name:'fixture.log',mimeType:'text/plain',buffer:Buffer.from('fixture log')});
  await page.waitForFunction(()=>document.querySelector('[name=attachment]').value);
  const response=page.waitForResponse(r=>r.request().method()==='POST'&&r.url()===endpoint);
  await doc.press('Control+Enter');assert((await response).ok());
  const file=await page.locator('[data-message-body] a[href*="/messages/file/"]').last().getAttribute('href');
  assert.equal(new URL(file).origin,site);
  const ok=await c.request.get(file),guest=await browser.newContext();
  assert.equal(await ok.text(),'fixture log');assert.match(ok.headers()['cache-control'],/no-store/);
  assert(!(await guest.request.get(file)).ok());
  await page.locator('[data-message-body] .mc-link').last().waitFor();
  await page.locator('.dm-mute').click();
  await page.waitForFunction(()=>document.querySelector('.dm-mute')?.getAttribute('aria-pressed')==='true');
  const tid=await page.locator('#thread-messages').getAttribute('data-thread-id');
  assert((await (await c.request.get(site+'/api/v1/messages/panel')).json()).find(r=>r.id===tid).muted);
  const invalid=await c.request.post(endpoint,{headers:{origin:site},form:{body:'x',attachment:'image,'+Buffer.from('<svg></svg>').toString('base64')}});
  assert.equal(invalid.status(),400);
  const img=await c.request.post(endpoint,{headers:{origin:site},form:{body:'',attachment:'image,'+(await page.screenshot()).toString('base64')}});
  assert(img.ok());
  const href=(await img.text()).match(/href="([^"]+\/messages\/file\/[^"]+)"/g).pop().split('"')[1];
  assert.equal(new URL(href).origin,site);
  assert.equal((await c.request.get(href)).headers()['content-type'],'image/avif');
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),390);
  await doc.click();
  const shot=page.locator('[data-thread-compose]');
  assert.equal(await shot.getAttribute('data-avif-quality'),'60');
  assert.equal(await shot.getAttribute('data-avif-speed'),'5');
  assert.equal(await shot.getAttribute('data-avif-side'),'1920');
  const isolated=await page.evaluate(()=>crossOriginIsolated);
  assert(isolated);
  const threads=await page.evaluate(()=>navigator.hardwareConcurrency);
  const assets=[];
  page.on('request',req=>assets.push(new URL(req.url()).pathname.split('/').pop()));
  const paste=()=>doc.evaluate((d,b)=>{
    const dt=new DataTransfer();
    dt.items.add(new File([Uint8Array.from(atob(b),c=>c.charCodeAt(0))],'shot.png',{type:'image/png'}));
    d.dispatchEvent(new ClipboardEvent('paste',{clipboardData:dt,bubbles:true,cancelable:true}));
  },png);
  const png=(await page.screenshot()).toString('base64');
  await paste();
  await page.locator(".image-edit-stage canvas").waitFor();
  await page.locator(".image-edit-dialog .primary-button").click();
  await page.locator('.mw-screen progress').waitFor();
  await page.locator('.mw-shot-remove').click();
  assert.equal(await page.locator('[name=attachment]').inputValue(),'');
  assert(await page.locator('.dm-send button[type=submit]').isEnabled());
  assets.length=0;
  await paste();
  await page.locator('.image-edit-stage canvas').waitFor();
  await page.locator('[data-rotate="1"]').click();
  await page.locator('[data-undo]').click();
  await page.locator('.image-edit-dialog .primary-button').click();
  await page.locator('.mw-screen progress').waitFor();
  assert(await page.locator('.dm-send button[type=submit]').isDisabled());
  await page.keyboard.type('during');
  await page.locator('.mw-screen[data-state=ready] img').waitFor({timeout:45000});
  assert.match(await page.locator('#message-body').inputValue(),/during/);
  if(threads>1){
    assert(assets.includes('avif-mt.wasm'));
    assert(assets.includes('avif-thread.js'));
    assert(!assets.includes('avif_enc.wasm'));
  }
  await page.locator('.mw-shot-preview').click();
  await page.locator('.mw-shot-viewer[open] img').click();
  await page.locator('.mw-shot-full').waitFor();
  await page.keyboard.press('Escape');
  await page.locator('.mw-shot-viewer').waitFor({state:'detached'});
  assert.deepEqual(await page.locator('.mw-screen img').evaluate(async img=>{
    await img.decode();return [img.naturalWidth,img.naturalHeight];
  }),[390,844]);
  const data=Buffer.from((await page.locator('[name=attachment]').inputValue()).split(',')[1],'base64');
  assert.equal(data.subarray(4,12).toString(),'ftypavif');
  const posted=page.waitForResponse(r=>r.request().method()==='POST'&&r.url()===endpoint);
  await page.locator('.dm-send button[type=submit]').click();
  assert((await posted).ok());
  const picture=page.locator('[data-message-body]').last().locator('.dm-screen img');
  await picture.waitFor();
  const url=await picture.evaluate(el=>el.src);
  assert((await (await c.request.get(url)).body()).equals(data));
  assert(!(await guest.request.get(url)).ok());
  // A portrait screenshot follows the configured long edge, preserving its aspect ratio.
  assert.deepEqual(await shot.evaluate(async form=>{
    const canvas=new OffscreenCanvas(1200,2400);
    canvas.getContext('2d').fillRect(0,0,1200,2400);
    const worker=new Worker(form.dataset.avifWorker,{type:'module'});
    try {
      const file=await canvas.convertToBlob();
      const blob=await new Promise((resolve,reject)=>{
        worker.onmessage=e=>resolve(e.data);
        worker.onerror=reject;
        worker.postMessage({file,wasmUrl:form.dataset.avifWasm,privateShot:true,
          maxSide:640,speed:9,quality:70});
      });
      const image=await createImageBitmap(blob);
      return [image.width,image.height];
    } finally {worker.terminate()}
  }),[320,640]);
  assert.deepEqual(errors,[]);
  console.log('PASS DM mobile focus, Ctrl+Enter, embeds, mute, isolated log, AVIF and invalid file');
 }finally{await browser.close()}
})().catch(err=>{console.error(err);process.exit(1)});
