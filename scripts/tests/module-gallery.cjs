// Browser smoke test. All synthetic updates are local DOM events, never product writes.
// Run from the repository root with node scripts/tests/module-gallery.cjs.
const assert = require('node:assert/strict');
const pw = require(process.env.PW || './browser/node_modules/playwright-core');
const root = process.env.MIRO_ORIGIN || 'https://miropencart.ru';
const slug = process.env.MIRO_CANARY || 'marketdesk-aliexpress';
const evidence = process.env.MIRO_EVIDENCE;

async function galleryTest(browser, engine, width, height) {
  const page = await browser.newPage({viewport:{width,height}, hasTouch:width < 500,
    reducedMotion:width === 320 ? 'reduce' : 'no-preference'});
  page.setDefaultTimeout(10000);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  const el = key => page.locator('[data-gallery-' + key + ']');
  const current = async () => {
    await el('full').waitFor();
    await el('full').evaluate(i => i.decode());
    const index = Number(await el('number').textContent()) - 1;
    const link = el('item').nth(index);
    const url = await link.evaluate(a => a.href);
    assert.equal(await el('original').getAttribute('href'), url);
    assert.equal(await el('full').evaluate(i => i.currentSrc), url);
    assert.equal(await el('open').evaluate(a => a.href), url);
    assert.equal(await el('caption').textContent(), await link.getAttribute('data-caption'));
    assert.equal(await el('full-caption').textContent(), await link.getAttribute('data-caption'));
    assert.equal(await el('full').getAttribute('alt'), await link.getAttribute('data-caption'));
    assert.equal(await link.getAttribute('aria-current'), 'true');
    assert.equal(await page.locator('.gallery-reel button[aria-current=true]').count(), 1);
    assert.equal(await page.locator('.gallery-reel button[tabindex="0"]').count(), 1);
    return index;
  };
  const capture = async suffix => {
    if (!evidence) return;
    await page.evaluate(() => document.fonts.ready);
    await page.waitForTimeout(300);
    await page.screenshot({path:evidence + '/' + engine + '-' + width + '-' + suffix + '.png'});
  };
  const swipe = async locator => {
    const box = await locator.boundingBox();
    const session = await page.context().newCDPSession(page);
    for (const [type, ratio] of [['touchStart',.8],['touchMove',.5],['touchMove',.2],['touchEnd',0]]) {
      const touchPoints = ratio ? [{x:box.x + box.width * ratio, y:box.y + box.height / 2}] : [];
      await session.send('Input.dispatchTouchEvent',{type,touchPoints});
    }
    await session.detach();
  };
  try {
    await page.goto(root + '/module/' + slug,{waitUntil:'domcontentloaded'});
    await page.evaluate(() => document.fonts.ready);
    const n = await el('item').count();
    assert.ok(n > 1, 'select a module with two or more images');
    const chosen = Math.min(n - 1, 4);
    await el('item').nth(chosen).click();
    await page.locator('[data-module-gallery]').evaluate(e => e.scrollIntoView({block:'center',behavior:'instant'}));
    await el('image').evaluate(e => e.decode());
    const caption = await el('caption').textContent();
    assert.ok(caption && await el('open').evaluate((a, text) => {
      const ids = a.getAttribute('aria-labelledby')?.split(' ') || [];
      return ids.map(id => document.getElementById(id)?.textContent).join(' ').startsWith(text + ' ');
    }, caption), 'accessible name should start with the visible caption');
    await capture('inline');
    const y = (await el('open').boundingBox()).y;
    await el('open').click();
    assert.equal(await current(), chosen);
    const frame = await el('full').boundingBox();
    assert.ok(frame.y >= 0 && frame.y + frame.height <= height + 1);
    for (const key of ['prev','next','zoom','close','original']) {
      const b = await el(key).boundingBox();
      assert.ok(b.width >= 44 && b.height >= 44 && b.x >= 0 && b.x + b.width <= width + 1, key);
      assert.ok(b.x >= frame.x + frame.width || b.x + b.width <= frame.x ||
        b.y + b.height <= frame.y || b.y >= frame.y + frame.height, key + ' covers image');
    }
    if (width <= 390 && slug === 'marketdesk-aliexpress') assert.ok(frame.width >= width - 17);
    if (width === 320) assert.equal(await el('dialog').evaluate(e => e.getAnimations().length), 0);
    await capture('full');
    await el('next').click();
    assert.equal(await current(), (chosen + 1) % n);
    await el('prev').click();
    assert.equal(await current(), chosen);
    await page.keyboard.press('End');
    assert.equal(await current(), n-1);
    await page.keyboard.press('ArrowRight');
    assert.equal(await current(), 0);
    await page.keyboard.press('ArrowLeft');
    assert.equal(await current(), n-1);
    await page.keyboard.press('Home');
    assert.equal(await current(), 0);
    const reel = page.locator('.gallery-reel');
    if (await reel.isVisible()) {
      await reel.locator('button').nth(1).click();
      assert.equal(await current(), 1);
      await page.keyboard.press('ArrowLeft');
      assert.equal(await current(), 0);
    }
    if (engine === 'chromium' && width < 500) {
      await swipe(el('full'));
      assert.equal(await current(), 1);
    }
    const before = await el('full').boundingBox();
    await el('zoom').click();
    assert.ok((await el('full').boundingBox()).width > 1.95 * before.width);
    await page.keyboard.press('Enter');
    assert.ok(!await el('dialog').evaluate(d => d.classList.contains('is-zoomed')));
    await el('full').click();
    const area = page.locator('.gallery-viewport');
    const box = await area.boundingBox();
    const scroll = () => area.evaluate(e => e.scrollLeft + e.scrollTop);
    const from = await scroll();
    await page.mouse.move(box.x + box.width/2, box.y + box.height/2);
    await page.mouse.down();
    await page.mouse.move(box.x + box.width/2 - 60, box.y + box.height/2 - 60,{steps:5});
    await page.mouse.up();
    assert.ok(await scroll() > from);
    await el('next').click();
    const last = await current();
    assert.ok(!await el('dialog').evaluate(d => d.classList.contains('is-zoomed')));
    await page.keyboard.press('Escape');
    await el('dialog').waitFor({state:'hidden'});
    await page.waitForFunction(() => document.activeElement.matches('[data-gallery-open]'));
    assert.ok(Math.abs((await el('open').boundingBox()).y - y) < 2, 'product moved behind dialog');
    assert.equal(await el('open').getAttribute('href'), await el('item').nth(last).evaluate(a => a.href));
    if (engine === 'chromium' && width < 500) {
      await swipe(el('image'));
      await page.waitForFunction(i => document.querySelectorAll('[data-gallery-item]')[i].ariaCurrent === 'true',(last+1)%n);
      assert.ok(!await el('dialog').isVisible());
    }
    await el('open').focus();
    await page.keyboard.press('Home');
    await page.keyboard.press('Enter');
    assert.equal(await current(), 0);
    // A cached previous decode must never appear under the next caption (Firefox).
    await el('next').evaluate(b => { for (let i=0; i<17; i++) b.click(); });
    assert.equal(await current(), 17 % n);
    // Replace the album while it is open, including a caption that must stay plain text.
    const update = count => page.evaluate(count => {
      const node = document.querySelector('[data-module-gallery]');
      const a = node.querySelector('[data-gallery-item]');
      const item = {url:a.href,stage:a.dataset.preview,thumbnail:a.querySelector('img').src,
        caption:'<em>Sample</em> ' + 'LongCaption'.repeat(30)};
      node.dispatchEvent(new CustomEvent('miro:frames',{detail:Array(count).fill(item)}));
    },count);
    await update(1);
    assert.ok(!await el('next').isVisible() && !await reel.isVisible());
    assert.equal(await el('full-caption').locator('em').count(),0);
    await update(8);
    await el('next').click();
    assert.equal(await current(), 1);
    assert.ok(await el('dialog').evaluate(e => e.scrollWidth <= e.clientWidth && e.scrollHeight <= e.clientHeight + 1));
    await el('close').click();
    await el('dialog').waitFor({state:'hidden'});
    assert.deepEqual(errors,[]);
    console.log(engine, width, height, 'OK', n, 'images, displayed', Math.round(frame.width), 'x', Math.round(frame.height));
  } finally { await page.close(); }
}
(async () => {
  for (const engine of ['chromium','firefox']) {
    const browser = await pw[engine].launch();
    try {
      for (const [w,h] of [[1440,900],[390,844],[320,640],[844,390]]) await galleryTest(browser, engine, w, h);
    } finally { await browser.close(); }
  }
})().catch(err => {console.error(err);process.exitCode = 1;});
