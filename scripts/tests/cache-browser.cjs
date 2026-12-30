// End-to-end smoke plus a synthetic catalog_update using real public AVIFs.
// Never mutate a production product to exercise its client-side subscription.
const {strict:assert} = require('node:assert');
const fs = require('node:fs');
const {execFileSync} = require('node:child_process');
const pw = require(process.env.PW || './browser/node_modules/playwright-core');
const base = 'https://miropencart.ru';
const dir = process.env.MIRO_EVIDENCE;
async function check(engine) {
  const b = await pw[engine].launch(engine === 'chromium' && process.env.CHROMIUM ? {executablePath:process.env.CHROMIUM} : {});
  try {
    let p = await b.newPage({viewport:{width:1366,height:840}});
    const report = {engine,version:b.version(),views:[],images:[],errors:[]};
    p.on('pageerror', e => report.errors.push(e.message));
    p.on('response', r => {
      if (r.request().resourceType() === 'image' && r.url().startsWith('https:'))
        report.images.push([new URL(r.url()).pathname, r.status(), r.headers()['content-type']]);
    });
    const captureStreams = () => {
      window.streams = [];
      window.EventSource = class extends EventSource {
        constructor(...args) { super(...args); window.streams.push(this); }
      };
    };
    await p.addInitScript(captureStreams);
    const target = process.env.MIRO_CANARY || 'sber-ecom';
    const modulePath = '/module/' + target;
    for (const path of ['/catalog','/','/blog','/news','/forum','/authors',modulePath]) {
      const r = await p.goto(base + path,{waitUntil:'domcontentloaded'});
      assert.equal(r.status(),200,path);
      await p.waitForTimeout(700);
      const broken = await p.evaluate(() => [...document.images].filter(el=>el.currentSrc && el.complete && !el.naturalWidth).map(el=>el.currentSrc));
      report.views.push({path,broken});
      if (path === '/catalog') {
        await p.waitForFunction(()=>streams.some(s=>s.url.endsWith('/sse/storefront')),null,{timeout:10000});
        report.catalog = await p.evaluate(async()=>{
          const cards = [...document.querySelectorAll('li[data-live-slug]')];
          const target = cards[0];
          const other = cards.find(c=>c.dataset.liveSlug !== target.dataset.liveSlug);
          const before = other.querySelector('[data-live-price]').textContent;
          const original = window.fetch;
          const urls = [];
          window.fetch = (...args) => {
            if (String(args[0]).endsWith('/live.json')) urls.push(args[0]);
            return original(...args);
          };
          const price = target.querySelector('[data-live-price]');
          const expected = price.textContent;
          price.textContent = '';
          const source = streams.find(s=>s.url.endsWith('/sse/storefront'));
          for (const slug of ['unrelated-test-item',target.dataset.liveSlug]) {
            source.dispatchEvent(new MessageEvent('catalog_update',{data:JSON.stringify({type:'item_changed',slug,revision:'trial'})}));
          }
          for (let n=0;n<120 && !price.textContent;n++) await new Promise(resolve=>setTimeout(resolve,50));
          window.fetch = original;
          return {urls, restored:price.textContent === expected, untouched:before === other.querySelector('[data-live-price]').textContent};
        });
        assert.ok(report.catalog.untouched && report.catalog.restored && report.catalog.urls.length===1,JSON.stringify(report.catalog));
      }
      assert.deepEqual(broken,[],path + JSON.stringify(broken));
    }
    await p.waitForFunction(()=>streams.some(s=>s.url.endsWith('/sse/storefront') && s.readyState===1),null,{timeout:38000});
    let stage = p.locator('[data-gallery-image]');
    await stage.evaluate(el=>el.decode());
    report.desktop = await stage.evaluate(el=>el.currentSrc);
    async function shot(key) {
      if (dir) execFileSync('magick',['-','-quality','80',dir+'/'+engine+'-'+key+'.avif'], {input:await p.screenshot()});
    }
    await shot('desktop');
    await p.close();
    p = await b.newPage({viewport:{width:390,height:844}});
    await p.addInitScript(captureStreams);
    p.on('pageerror', e => report.errors.push(e.message));
    await p.goto(base + modulePath,{waitUntil:'domcontentloaded'});
    stage = p.locator('[data-gallery-image]');
    await stage.evaluate(el=>el.decode());
    report.mobile = await stage.evaluate(el=>el.currentSrc);
    await shot('mobile');
    await stage.evaluate(el=>el.scrollIntoView({block:'center',behavior:'instant'}));
    await p.locator('[data-gallery-item] img').evaluateAll(images=>Promise.all(images.slice(0,4).map(el=>{el.loading='eager';return el.decode();})));
    await p.waitForTimeout(1600);
    await shot('gallery');
    await p.waitForFunction(()=>streams.some(s=>s.url.endsWith('/sse/storefront') && s.readyState===1),null,{timeout:38000});
    const projection = await p.evaluate(async()=> (await fetch(location.pathname+'/live.json')).json());
    assert.equal(projection.slug,target);
    assert.ok(projection.gallery.length>1);
    await p.locator('[data-gallery-item]').nth(1).click();
    await p.locator('[data-gallery-open]').click();
    await p.locator('[data-gallery-dialog][open]').waitFor();
    await p.waitForTimeout(600);
    report.synthetic = await p.evaluate(async data => {
      const emit = slug => streams.find(s=>s.url.endsWith('/sse/storefront')).dispatchEvent(new MessageEvent('catalog_update',{
        data:JSON.stringify({type:'item_changed',slug,revision:'trial'})}));
      const old = window.fetch;
      let calls = 0;
      const before = scrollY;
      window.fetch = (url, opts) => {
        if (!String(url).endsWith('/live.json')) return old(url,opts);
        calls++;
        return Promise.resolve(Response.json({...data,gallery:[...data.gallery.slice(1,2),data.gallery[0],...data.gallery.slice(2)],price:'TEST'}));
      };
      emit('unrelated-test-item');
      emit(data.slug);
      for (let i=0;i<100 && document.querySelector('[data-live-price]').textContent !== 'TEST';i++)
        await new Promise(resolve=>setTimeout(resolve,50));
      window.fetch = old;
      const full = document.querySelector('[data-gallery-full]');
      await full.decode();
      await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)));
      return {calls, scroll:scrollY-before, zoom:!!document.querySelector('[data-gallery-dialog][open]'),
        replaced:new URL(full.src).pathname === new URL(data.gallery[0].url,location.href).pathname,
        price:document.querySelector('[data-live-price]').textContent === 'TEST',
        second:document.querySelectorAll('[data-gallery-item]')[1].getAttribute('aria-current')};
    },projection);
    if (dir) fs.writeFileSync(dir+'/'+engine+'.json',JSON.stringify(report,null,2));
    console.log(JSON.stringify({...report,images:report.images.length}));
    assert.deepEqual(report.synthetic,{calls:1,scroll:0,zoom:true,replaced:true,price:true,second:'true'});
    assert.deepEqual(report.images.filter(([,status,mime])=>status!==304 && (status!==200 || !/^image\/(avif|svg\+xml)\b/.test(mime))),[]);
    assert.deepEqual(report.errors,[]);
  } finally {await b.close();}
}
(async()=>{for(const name of ['chromium','firefox']) await check(name);})().catch(err=>{console.error(err);process.exitCode=1;});
