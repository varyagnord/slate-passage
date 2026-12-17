// Anonymous GET-only check in a fresh browser context. Never submits checkout.
const {chromium} = require('playwright');
const assert = require('node:assert/strict');

async function run() {
  const browser = await chromium.launch({executablePath:process.env.CHROME});
  try {
    const page = await browser.newPage({viewport:{width:375,height:820}});
    const origin = 'https://miropencart.ru';
    await page.route('**/*', route => {
      const req = route.request();
      return new URL(req.url()).origin === origin && req.method() === 'GET'
        ? route.continue() : route.abort();
    });
    const open = path => page.goto(origin+path,{waitUntil:'domcontentloaded'});
    for (const slug of ['strizh','indexnow']) {
      await open('/module/'+slug);
      await page.locator('[data-cart-add]').click();
      assert.equal(page.url(),origin+'/module/'+slug);
    }
    await open('/cart');
    const rows = page.locator('[data-cart-row]');
    assert.equal(await rows.count(),2);
    for (const width of [320,375,768,1280]) {
      await page.setViewportSize({width,height:860});
      assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth),width);
    }
    await page.locator('[data-remove="strizh"]').click();
    await page.locator('[data-cart-row="strizh"]').waitFor({state:'detached'});
    assert.equal(await rows.count(),1);
    await page.locator('a[href="/checkout/indexnow"]').click();
    await page.waitForURL(/auth\/login/);
    assert.equal(new URL(page.url()).searchParams.get('next'),'/checkout/indexnow');
  } finally { await browser.close(); }
}
run().catch(error=>{console.error(error);process.exitCode=1});
