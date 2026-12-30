'use strict';
// Run against a seeded local instance. No messages, orders or analytics choices are sent.
const assert = require('node:assert/strict');
const pw = require(process.env.PW || './browser/node_modules/playwright-core');
const origin = new URL(process.env.MOBILE_ORIGIN || 'http://localhost:3000');
assert(['localhost','127.0.0.1','[::1]'].includes(origin.hostname));
const engine = process.env.ENGINE || 'chromium';

async function exercise(browser) {
  const page = await browser.newPage({
    viewport:{width:360,height:690},hasTouch:true,isMobile:engine !== 'firefox',
    reducedMotion:'reduce',serviceWorkers:'block',
  });
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', err => errors.push(err.message));
  let choices = 0;
  await page.route('**/*', route => {
    const req = route.request(), url = new URL(req.url());
    if (url.origin !== origin.origin) return route.abort();
    if (url.pathname === '/api/v1/promotion/choice' && req.method() === 'POST') {
      choices++;
      return route.fulfill({status:503,body:''});
    }
    return ['GET','HEAD'].includes(req.method()) ? route.fallback() : route.abort();
  });
  const locate = s => page.locator(s).first();
  const tap = s => locate(s).tap();
  async function checkWidth(label) {
    await page.evaluate(() => document.fonts.ready.then(() => true));
    const {w,max} = await page.evaluate(() => ({w:innerWidth,max:document.documentElement.scrollWidth}));
    assert(max <= w, label+' is '+max+'px at '+w+'px');
  }
  async function reachable(s) {
    const hit = await locate(s).evaluate(e => {
      const b = e.getBoundingClientRect();
      return b.width >= 40 && b.height >= 40 && b.top >= -1 && b.bottom <= innerHeight+1 &&
        e.contains(document.elementFromPoint(b.x+b.width/2,b.y+b.height/2));
    });
    assert(hit,'Target not reachable: '+s);
  }
  const go = async path => {
    const res = await page.goto(new URL(path,origin).href,{waitUntil:'domcontentloaded'});
    assert.equal(res.status(),200,path);
    await checkWidth(path);
  };
  await go('/');
  const consent = locate('[data-consent-bar]');
  const menu = '[data-site-menu] > summary';
  await consent.waitFor();
  await reachable('.task-search-submit');
  await reachable('[data-search-open]');
  await tap(menu);
  await consent.waitFor({state:'hidden'});
  await tap('.header-menu .catalog-nav summary');
  const panel = locate('[data-site-menu] > div');
  await panel.evaluate(e => { e.scrollTop = e.scrollHeight; });
  assert(await panel.evaluate(e => e.getBoundingClientRect().bottom <= innerHeight+1 &&
    e.scrollHeight-e.scrollTop <= e.clientHeight+1));
  await tap(menu);
  await consent.waitFor();
  const retry = page.waitForResponse(r => r.url().endsWith('/api/v1/promotion/choice'));
  await tap('[data-consent-bar] button[value=no]');
  assert.equal((await retry).status(),503);
  await consent.waitFor();
  assert.equal(choices,1);
  await tap('[data-chat-toggle]');
  await consent.waitFor({state:'hidden'});
  await tap('#chat-body');
  for (const [width,height] of [[360,296],[746,280],[320,568]]) {
    await page.setViewportSize({width,height});
    await checkWidth('chat');
    for (const s of ['[data-chat-toggle]','#chat-body','#chat-send','#chat-image-control','#chat-emoji-toggle']) await reachable(s);
  }
  await tap('#chat-emoji-toggle');
  await locate('#chat-emoji-toggle').focus();
  await page.keyboard.press('Escape');
  await locate('#chat-emoji[open]').waitFor({state:'hidden'});
  await locate('[data-chat-dock][open]').waitFor();
  await page.keyboard.press('Escape');
  await consent.waitFor();
  await page.setViewportSize({width:390,height:844});
  await tap('[data-chat-toggle]');
  await tap('[data-search-open]');
  const palette = 'dialog[open][data-search-palette]';
  await locate(palette).waitFor();
  assert.equal(await page.locator('[data-chat-dock][open]').count(),0);
  await locate(palette+' input[type=search]').fill('модуль');
  await locate(palette+' [data-search-panel]').waitFor();
  await page.setViewportSize({width:640,height:300});
  await reachable('[data-search-palette-close]');
  assert(await locate(palette).evaluate(e => e.getBoundingClientRect().bottom <= innerHeight+1));
  await tap(palette+' [data-search-clear]');
  assert.equal(await locate(palette+' input[type=search]').inputValue(),'');
  await tap('[data-search-palette-close]');
  await locate(palette).waitFor({state:'hidden'});
  await page.setViewportSize({width:320,height:640});
  for (const path of ['/catalog','/exchange','/forum','/authors','/news','/blog','/cart','/favorites','/auth/login','/contact-admin']) {
    await go(path);
  }
  const field = locate('main input[type=email]');
  await field.fill('invalid');
  assert(await field.evaluate(e => e.validity.typeMismatch && parseFloat(getComputedStyle(e).fontSize)>=16));
  await field.fill('mobile@example.org');
  assert(await field.evaluate(e => e.checkValidity()));
  for (const lang of ['ru','en','de','es','fr','uk','kk','be','uz','az','hy','ka','ro','sr']) {
    await go(lang==='ru'?'/':'/'+lang+'/');
    assert.equal(new URL(page.url()).pathname,lang==='ru'?'/':'/'+lang+'/');
    await reachable(menu);
    await reachable('[data-search-open]');
    assert(await locate('.brand-footer .site-languages summary').evaluate(e => e.getBoundingClientRect().height >= 44));
    await page.setViewportSize({width:390,height:844});
    await checkWidth(lang);
    await page.setViewportSize({width:320,height:640});
  }
  // Use only the temporary local account from the isolated checkout fixture.
  if (process.env.MOBILE_FIXTURE_SESSION) {
    await page.context().addCookies([{
      url:origin.href,name:'miropencart-customer',value:process.env.MOBILE_FIXTURE_SESSION,
    }]);
    await go('/forum/new');
    for (const selector of ['[hx-post="/forum/preview"]', 'a.secondary-button[href="/forum"]']) {
      const action = locate('main '+selector);
      await action.waitFor();
      assert(await action.evaluate(el => {
        const {height,width} = el.getBoundingClientRect();
        return height >= 44 && width >= 44;
      }), 'Small forum action: '+selector);
    }
    async function selected(id) {
      await locate('#'+id).waitFor();
      assert.equal(await locate('.buyer-tabs [aria-current]').getAttribute('href'),'#'+id);
      assert.deepEqual(await page.locator('#library:visible,#orders:visible,#settings:visible')
        .evaluateAll(items=>items.map(e=>e.id)),[id]);
    }
    await go('/account');
    await selected('library');
    for (const id of ['orders','settings','library']) {
      await tap('.buyer-tabs a[href="#'+id+'"]');
      await selected(id);
    }
    await page.goBack();
    await selected('settings');
    await page.goForward();
    await selected('library');
    await tap('.buyer-tabs a[href="/favorites"]');
    await page.waitForURL(origin.origin+'/favorites');
    await go('/account?orders_page=1');
    await selected('orders');
    await go('/account?orders_page=1&library_page=1#orders');
    await selected('orders');
    await go('/account#settings');
    await selected('settings');
  }
  assert.deepEqual(errors,[]);
  console.log(engine+' mobile: menu, consent retry, chat, keyboard, search, validation, 14 locales OK');
}
(async()=>{
  const browser = await pw[engine].launch();
  try { await exercise(browser); } finally { await browser.close(); }
})().catch(err=>{console.error(err);process.exitCode=1;});
