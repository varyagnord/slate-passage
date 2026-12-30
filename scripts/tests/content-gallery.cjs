// Read-only browser checks. Fixture images live only in this page, never in the CMS.
const assert = require('node:assert/strict');
const pw = require(process.env.PW || './browser/node_modules/playwright-core');
const root = process.env.MIRO_ORIGIN || 'https://miropencart.ru';
const docs = process.env.MIRO_DOCS || 'https://docs.miropencart.ru';
const cases = {
  docs:[docs + '/easycatalog-ai', '[data-doc-content]'],
  blog:[root + '/blog/opencart-supplier-prices', 'article[lang]'],
  news:[root + '/news/daily-2026-12-29', '.news-story'],
  forum:[root + '/forum/troubleshooting/diagnostics', '#topic-body'],
  module:[root + '/module/marketdesk-aliexpress', '#section-overview [data-gallery-content]']
};

// Keep chat traffic entirely on the test page, even on a production smoke run.
async function chat(page) {
  const attachment = '/media/images/gallery-test.avif';
  const messages = [{id:'400',author:'Guest',written_at:'15:10',body:'Photo',attachment,handle:'1234',reactions:[]}];
  const requests = [];
  page.on('request',req=>{ if (req.url().includes('image-gallery.js')) requests.push(req.url()); });
  await page.route('**/chat/window*', r => r.fulfill({json:{messages,generation:2,enabled:true,newer:false,older:false}}));
  await page.route('**' + attachment, r => r.fulfill({path:'crates/templates/static/editorial/prices.avif'}));
  await page.routeWebSocket('**/chat/ws*', () => {});
  await page.goto(root + '/', {waitUntil:'domcontentloaded',timeout:30000});
  await page.locator('[data-chat-toggle]').click();
  const target = page.locator('#chat-messages a[data-gallery-content] img');
  await target.waitFor();
  const dialog = page.locator('[data-gallery-dialog][data-bound]');
  await dialog.waitFor({state:'attached'});
  await target.click();
  await page.locator('[data-gallery-full]').waitFor();
  await page.evaluate(() => {
    const row = document.querySelector('#chat-messages li');
    row.replaceWith(row.cloneNode(true));
  });
  assert.ok(await dialog.isVisible());
  await page.keyboard.press('Escape');
  await page.waitForFunction(()=>document.activeElement?.matches('#chat-messages a'));
  assert.ok(await page.locator('[data-chat-dock]').evaluate(e => e.open));
  await target.click();
  await page.locator('[data-gallery-full]').waitFor();
  await page.evaluate(()=>document.querySelector('#chat-messages li').remove());
  await dialog.waitFor({state:'hidden'});
  assert.equal(requests.length,1);
}

async function exercise(browser, engine, section, width) {
  const page = await browser.newPage({serviceWorkers: section === 'chat' ? 'block' : 'allow', viewport:{width,height:width===320 ? 640 : 900},
    hasTouch:width < 500, reducedMotion:width===320 ? 'reduce' : 'no-preference'});
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  const [url, selector] = cases[section] || [];
  const el = key => page.locator('[data-gallery-' + key + ']');
  const dialog = el('dialog');
  const ready = async () => {
    await el('full').waitFor();
    assert.ok(await el('full').evaluate(i => i.complete && !!i.naturalWidth &&
      i.currentSrc === document.querySelector('[data-gallery-original]').href));
    assert.ok(await dialog.evaluate(d => d.scrollWidth <= d.clientWidth && d.scrollHeight <= d.clientHeight + 1));
  };
  const close = async trigger => {
    await page.keyboard.press('Escape');
    await dialog.waitFor({state:'hidden'});
    await page.waitForFunction(() => !document.querySelector('[data-gallery-full]').hasAttribute('src'));
    assert.ok(await trigger.evaluate(n => n === document.activeElement), 'focus did not return');
  };
  try {
    if (section==='chat') {
      await chat(page);
      assert.deepEqual(errors,[]);
      console.log(engine,section,width,'OK');
      return;
    }
    assert.equal((await page.goto(url,{waitUntil:'domcontentloaded',timeout:30000})).status(), 200);
    const group = page.locator(selector).first();
    assert.equal(await dialog.count(), 1);
    assert.ok(await group.evaluate(node => node.hasAttribute('data-gallery-content')), section);
    if (section === 'forum' || section === 'news') {
      // Text-only examples. Exercise real public markup without creating a post.
      await group.evaluate((group, forum) => {
        const container = forum ? group : group.querySelector('.prose-content');
        const src = '/static/editorial/prices.avif';
        const frame = '<figure><img alt="Sample" src="' + src + '"><figcaption>&lt;b&gt;Photo&lt;/b&gt;</figcaption></figure>';
        container.insertAdjacentHTML('beforeend', frame + '<a href="' + src + '?original=1"><img src="' + src + '" alt="Second"></a>' +
          '<a href="/blog?to=picture.avif"><img src="' + src + '"></a>' +
          '<span data-no-zoom><img src="' + src + '"></span>' +
          '<a href="https://example.invalid/link.avif"><img src="' + src + '"></a>' +
          '<a href="data:text/plain,example"><img src="' + src + '"></a>' +
          '<a href="/news" download><img src="' + src + '"></a>' +
          '<img src="' + document.querySelector('.brand-mark img').src + '" aria-hidden="true">');
        if (forum) group.insertAdjacentHTML('afterend','<div data-post-body data-gallery-content id="reply">' + frame + '</div>');
        document.dispatchEvent(new CustomEvent('htmx:after:swap',{detail:{target:group.parentElement}}));
      },section==='forum');
    }
    const first = group.locator('img[data-zoomable]').first();
    await first.waitFor();
    const expected = await group.locator('img[data-zoomable]').count();
    if (section==='forum' || section==='news') assert.equal(expected,2);
    if (section==='docs' || section==='module') assert.ok(expected > 1);
    await first.scrollIntoViewIfNeeded();
    await page.evaluate(() => document.fonts.ready);
    await first.focus();
    const top = await page.evaluate(() => scrollY);
    await page.keyboard.press('Enter');
    await ready();
    assert.equal(Number(await el('total').textContent()),expected);
    assert.equal(await el('prev').isVisible(),expected>1);
    assert.equal(await page.locator('.gallery-reel button').count(),expected>1 ? expected : 0);
    if (section==='forum' || section==='news') {
      assert.equal(await el('full-caption').textContent(),'<b>Photo</b>');
      assert.equal(await el('full-caption').locator('b').count(),0);
    }
    if (process.env.MIRO_EVIDENCE && ['docs','blog'].includes(section)) {
      await page.waitForTimeout(300);
      await page.screenshot({path:process.env.MIRO_EVIDENCE + '/' + section + engine + width + '.png'});
    }
    await page.keyboard.press('=');
    assert.ok(await dialog.evaluate(d=>d.classList.contains('is-zoomed')));
    await page.keyboard.press('0');
    assert.ok(!await dialog.evaluate(d=>d.classList.contains('is-zoomed')));
    if (expected > 1) {
      await el('next').click();
      await ready();
      assert.equal(await el('number').textContent(),'2');
      if (section==='forum' || section==='news') assert.ok((await el('original').getAttribute('href')).endsWith('?original=1'));
    }
    await close(first);
    assert.ok(Math.abs(await page.evaluate(() => scrollY)-top)<2,'lost reading position');
    if (section==='docs') {
      const next = page.locator('[data-doc-page] a[hx-get$="/02-card"]').first();
      await page.evaluate(() => { window.initialViewer = document.querySelector('[data-gallery-dialog]'); });
      await next.evaluate(a=>a.click());
      await page.waitForURL(/\/02-card$/);
      await page.waitForFunction(() => document.querySelector('[data-doc-content] img[data-zoomable]') &&
        document.querySelector('[data-doc-content] img').complete);
      assert.ok(await dialog.evaluate(d=>window.initialViewer===d),'viewer should survive HTMX navigation');
      // WebKit can deliver a click to the outgoing chapter during its view transition.
      await page.waitForFunction(() => !CSS.supports('selector(:active-view-transition)') ||
        !document.documentElement.matches(':active-view-transition'));
      await first.click();
      await ready();
      assert.equal(await el('full').getAttribute('alt'), await first.getAttribute('alt'));
      await close(first);
      await page.goBack({waitUntil:'domcontentloaded'});
      await page.waitForFunction(() => document.querySelectorAll('[data-doc-content] img[data-zoomable]').length === 3);
      await first.focus();
      assert.ok(await dialog.evaluate(d=>window.initialViewer===d),'history should preserve the viewer');
      await page.keyboard.press('Space');
      await ready();
      assert.equal(await dialog.count(),1);
      await close(first);
    }
    if (section==='forum' || section==='news') {
      const a = group.locator('a[href$="?original=1"]');
      await a.focus();
      await page.keyboard.press('Enter');
      await ready();
      assert.equal(await el('number').textContent(),'2');
      await close(a);
      assert.equal(await a.evaluate(n => {
        const ev = new MouseEvent('click',{bubbles:true,cancelable:true,ctrlKey:true});
        let intercepted;
        window.addEventListener('click',event=>{intercepted=event.defaultPrevented;event.preventDefault();},{once:true});
        n.querySelector('img').dispatchEvent(ev);
        return intercepted;
      }),false);
    }
    if (section==='forum') {
      const reply = page.locator('#reply img');
      await reply.click();
      await ready();
      assert.equal(await el('total').textContent(),'1');
      assert.ok(!await el('next').isVisible());
      await close(reply);
    }
    assert.deepEqual(errors,[]);
    console.log(engine,section,width,expected,'OK');
  } finally { await page.close(); }
}

(async () => {
  for (const engine of (process.env.MIRO_BROWSERS || 'chromium firefox').split(' ')) {
    const browser = await pw[engine].launch();
    try {
      for (const section of (process.env.MIRO_CASES || [...Object.keys(cases),'chat'].join(' ')).split(' ')) {
        const widths = section === 'docs' ? [320,390,1440] : [390,1440];
        for (const width of widths) await exercise(browser,engine,section,width);
      }
    } finally {await browser.close();}
  }
})().catch(err=>{console.error(err); process.exitCode = 1;});
