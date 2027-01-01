'use strict';
// Local seeded server only. Optional synthetic seller and owner sessions exercise private pages.
const assert = require('node:assert/strict');
const pw = require(process.env.PW || './browser/node_modules/playwright-core');
const origin = new URL(process.env.DESKTOP_ORIGIN || 'http://localhost:3000').origin;
assert(['localhost','127.0.0.1','[::1]'].includes(new URL(origin).hostname));
const engine = process.env.ENGINE || 'chromium';
const widths = [1024,1152,1217,1280,1366,1440,1920,2560,3840];
const languages = 'ru en de es fr uk kk be uz az hy ka ro sr'.split(' ');

async function fixture(browser, cookies = [], javaScriptEnabled = true) {
  const page = await browser.newPage({serviceWorkers:'block', reducedMotion:'reduce',
    javaScriptEnabled, viewport:{width:1280,height:720}});
  page.setDefaultTimeout(7500);
  await page.context().addCookies(cookies.map(c => ({url:origin, ...c})));
  await page.route('**/*', route => {
    const req = route.request();
    return new URL(req.url()).origin === origin && ['GET','HEAD'].includes(req.method())
      ? route.continue() : route.abort();
  });
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  return {
    page,
    async visit(path) {
      if (process.env.VERBOSE) console.log(engine,path);
      const res = await page.goto(origin+path, {waitUntil:javaScriptEnabled ? 'domcontentloaded' : 'load'});
      assert.equal(res.status(),200,path);
      assert.equal(new URL(page.url()).pathname,path);
      if (javaScriptEnabled) await page.evaluate(() => document.fonts.ready.then(() => true));
    },
    async finish() { await page.context().close(); assert.deepEqual(errors,[]); },
  };
}

async function layout(page) {
  for (const width of widths) {
    await page.setViewportSize({width,height:width < 1440 ? 720 : 900});
    const clips = await page.evaluate(() => {
      const selectors = ['html','.header-nav-inline','.staff-crumbs','.staff-nav-text',
        '.staff-top-actions','.staff-tabs','.pe-tools','.consent-bar-actions button','.staff-main'];
      return Array.from(document.querySelectorAll(selectors.join(',')))
        .filter(el => el.clientWidth && el.scrollWidth > el.clientWidth+1)
        .map(el => el.className || el.tagName);
    });
    assert.deepEqual(clips,[],page.url()+' at '+width+'px');
  }
  await page.setViewportSize({width:1280,height:720});
}

// Move through actual tab stops, including controls just below the fold.
async function tabThrough(page, start, count) {
  await page.locator(start).first().focus();
  for (let n=0; n<count; n++) {
    await page.keyboard.press('Tab');
    const covered = await page.evaluate(() => {
      const el = document.activeElement;
      if (!el || el === document.body) return '';
      const rect = el.getClientRects()[0];
      if (!rect || rect.width < 5 || rect.height < 5) return '';
      const top = document.elementFromPoint(rect.left+rect.width/2, rect.top+rect.height/2);
      if (top && !el.contains(top) && top.closest('.site-header,.pe-save,.desk-save-bar,.staff-topbar,.consent-bar,.home-chat-dock'))
        return el.tagName+' '+el.className+' behind '+top.tagName;
      return '';
    });
    assert.equal(covered,'',page.url()+' Tab '+n+' '+covered);
  }
}

async function storefront(browser) {
  const {page,visit,finish} = await fixture(browser);
  for (const lang of languages) {
    await visit(lang === 'ru' ? '/' : '/'+lang+'/');
    await page.locator('[data-consent-bar]').waitFor();
    await layout(page);
    const target = page.locator('.brand-footer .site-languages summary').first();
    assert(await target.evaluate(el => el.offsetHeight >= 32 && el.offsetWidth >= 24));
    if (lang === 'fr' || lang === 'ru') {
      const open = page.locator('[data-search-open]').first();
      await open.click();
      await page.locator('dialog[open][data-search-palette]').waitFor();
      await page.keyboard.press('Escape');
      await page.locator('dialog[open][data-search-palette]').waitFor({state:'hidden'});
      await tabThrough(page,'.task-search-submit',38);
      await target.focus();
      await page.keyboard.press('Enter');
      await page.locator('.brand-footer .site-languages[open]').first().waitFor();
    }
  }
  await finish();
}

async function seller(browser, value, js) {
  const {page,visit,finish} = await fixture(browser,[{name:'miropencart-customer',value}],js);
  await visit('/seller/modules/new');
  const save = page.locator('.pe-save button');
  assert(await save.evaluate(el => el.form === document.getElementById('product-card') && el.type === 'submit'));
  await layout(page);
  if (js) {
    await page.locator('.pe-aside').waitFor();
    await tabThrough(page,'#product-card input[name=title]',12);
    await page.locator('.pe-tabs a[href="#license"]').click();
    await save.click();
    await page.locator('#basics:not([hidden])').waitFor();
    assert(await page.locator('.pe-save [role=status]').textContent());
  } else {
    assert(await page.locator('.pe-aside').isHidden());
    await save.click();
    assert(await page.locator('#product-card input[name=title]').evaluate(el => el.matches(':user-invalid')));
  }
  await finish();
}

async function owner(browser, cookie) {
  const {page,visit,finish} = await fixture(browser,cookie.split('; ').map(pair => {
    const i = pair.indexOf('=');
    assert(i > 0);
    return {name:pair.slice(0,i),value:pair.slice(i+1)};
  }));
  for (const path of ['/admin','/admin/blog','/admin/blog?new=1','/admin/newsroom','/admin/storage','/admin/payments/subscriptions','/admin/announcements','/admin/modules','/admin/forum']) {
    await visit(path);
    await layout(page);
    if (path === '/admin/newsroom')
      await tabThrough(page,'.nr-settings-form input[name=daily]',12);
    if (path === '/admin/blog?new=1') {
      const trigger = page.locator('.staff-help-trigger').first();
      await page.keyboard.press('Tab');
      await trigger.focus();
      await page.locator('.staff-help-panel').waitFor();
      await page.keyboard.press('Tab');
      assert.equal(await trigger.getAttribute('aria-expanded'),'false');
    }
    if (path === '/admin/modules')
      assert.equal(await page.locator('a[href$="/manage"].truncate').count(),0);
    if (path === '/admin/forum')
      assert.equal(await page.locator('textarea[name=body_markdown]:not([aria-label])').count(),0);
  }
  await finish();
}

(async () => {
  const browser = await pw[engine].launch();
  try {
    await storefront(browser);
    if (process.env.DESKTOP_SELLER) for (const js of [true,false]) await seller(browser,process.env.DESKTOP_SELLER,js);
    if (process.env.DESKTOP_OWNER) await owner(browser,process.env.DESKTOP_OWNER);
    console.log(engine, 'desktop layout OK', {languages:languages.length,widths:widths.length,
      seller:!!process.env.DESKTOP_SELLER,owner:!!process.env.DESKTOP_OWNER});
  } finally { await browser.close(); }
})().catch(err => { console.error(err); process.exitCode = 1; });
