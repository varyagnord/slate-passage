// Use only public pages. SITE and DOCS must point to separate origins.
import { createRequire } from 'node:module';
import assert from 'node:assert/strict';
const {chromium} = createRequire(import.meta.url)(process.env.PLAYWRIGHT_CORE || 'playwright-core');
const site = process.env.SITE || 'http://localhost:18088';
const docs = process.env.DOCS || 'http://docs.localhost:18088';
const browser = await chromium.launch({executablePath:process.env.CHROMIUM || '/usr/bin/chromium-browser'});
try {
  for (const [width, reduce] of [[1440,false],[390,false],[320,true]]) {
    const page = await browser.newPage({viewport:{width,height:900},reducedMotion:reduce?'reduce':'no-preference'});
    page.setDefaultTimeout(30000);
    const events = [];
    page.on('console', msg => {if(msg.text().startsWith('transition:')) events.push(msg.text())});
    page.on('pageerror', err => console.error(err.message.slice(0,120)));
    await page.addInitScript(() => {
      Object.defineProperty(navigator,'connection',{value:{saveData:false,effectiveType:'4g'}});
      const animate = Element.prototype.animate;
      Element.prototype.animate = function(frames, opts) {
        if (opts?.id?.startsWith('site-')) {
          console.log('transition:'+opts.id+':'+this.tagName);
          if (frames.some(frame=>'opacity' in frame) ||
              performance.getEntriesByName('first-contentful-paint','paint').length)
            console.log('transition:invalid');
        }
        return animate.call(this,frames,opts);
      };
      addEventListener('pagereveal', e => {
        if(e.viewTransition) console.log('transition:native');
        const start = performance.now();
        requestAnimationFrame(function sample() {
          for(const el of document.querySelectorAll('body > main,body > footer,body > header')) {
            if(getComputedStyle(el).opacity!=='1') console.log('transition:invalid');
          }
          if(performance.now()-start<500) requestAnimationFrame(sample);
        });
      });
    });
    await page.goto(site+'/',{waitUntil:'domcontentloaded'});
    async function menu(name) {
      if(width<1024) await page.locator('[data-site-menu] > summary').click();
      return page.locator('header a[data-nav-section='+name+']:visible').first();
    }
    await page.waitForFunction(()=>document.readyState!=='loading' && !!document.querySelector('link[rel=preconnect]'));
    const nav = await menu('docs');
    if (width===1440) {
      // Cancel the browser default after our window handler to emulate a failed navigation.
      const checks = await nav.evaluate(async anchor => {
        const active = () => document.getAnimations().some(a=>a.id==='site-leave');
        const click = init => {
          window.addEventListener('click',e=>e.preventDefault(),{once:true});
          anchor.dispatchEvent(new MouseEvent('click',{bubbles:true,cancelable:true,...init}));
          return active();
        };
        const modified = click({ctrlKey:true});
        anchor.addEventListener('click', e=>e.preventDefault(),{once:true});
        const prevented = click({});
        const normal = click({});
        await new Promise(resolve=>setTimeout(resolve,480));
        return [modified,prevented,normal,active(),getComputedStyle(document.querySelector('main')).opacity];
      });
      assert.deepEqual(checks,[false,false,false,false,'1']);
    }
    await nav.hover();
    await page.waitForFunction(origin => [...document.querySelectorAll('link[rel=prefetch]')].some(l=>new URL(l.href).origin===origin),docs);
    assert.equal(await page.locator('link[rel=preconnect][href^="'+docs+'"]').count(),1);
    assert.equal(await nav.evaluate(a=>a.hasAttribute('hx-preload')),false);
    for(const [name,origin] of [['docs',docs],['catalog',site],['forum',site]]) {
      const a=name==='docs'?nav:await menu(name);
      events.length=0;
      if(name==='catalog') {await a.focus(); await a.press('Enter')} else await a.click();
      await page.waitForURL(u=>u.origin===origin && (name==='docs'||u.pathname==='/'+name),{waitUntil:'domcontentloaded'});
      await page.waitForTimeout(380);
      console.log(width,name,events.join(','));
      assert(!events.some(item=>item.endsWith(':HEADER')));
      if(reduce) assert.equal(events.length,0);
      else if(name==='forum') assert(events.includes('transition:native'));
      else {
        // With slow assets the browser can paint before navigation.js runs.
        assert(events.length<=1 && events.every(event=>event==='transition:site-enter:MAIN'));
      }
      assert.equal(await page.locator('body > main').evaluate(el=>getComputedStyle(el).opacity),'1');
      assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    }
    await page.goBack({waitUntil:'domcontentloaded'});
    await page.goBack({waitUntil:'domcontentloaded'});
    await page.waitForTimeout(420);
    assert.equal(new URL(page.url()).origin,docs);
    assert.equal(await page.locator('body > main').evaluate(el=>getComputedStyle(el).opacity),'1');
    await page.goForward({waitUntil:'domcontentloaded'});
    await page.waitForTimeout(420);
    assert.equal(new URL(page.url()).origin,site);
    assert.equal(await page.locator('body > main').evaluate(el=>getComputedStyle(el).opacity),'1');
    await page.close();
  }
  for (const connection of [{saveData:true},{effectiveType:"2g"}]) {
  const saver=await browser.newPage();
  await saver.addInitScript(value=>Object.defineProperty(navigator,'connection',{value}),connection);
  await saver.goto(site+'/',{waitUntil:'domcontentloaded'});
  await saver.locator('header a[data-nav-section=docs]:visible').first().hover();
  await saver.waitForTimeout(220);
  assert.equal(await saver.locator('link[rel=prefetch], link[rel=preconnect][href^="'+docs+'"]').count(),0);
  await saver.close();
  }
} finally { await browser.close() }
