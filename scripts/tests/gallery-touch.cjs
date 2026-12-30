// Chromium touch pipeline. Run from the repository root with node scripts/tests/gallery-touch.cjs.
// The real-device rotation and Android input checks complement these viewport tests.
const assert = require('node:assert/strict');
const { chromium } = require(process.env.PW || './browser/node_modules/playwright-core');

async function gallery(browser) {
  const portrait = {width:360, height:690};
  const page = await browser.newPage({viewport:portrait, isMobile:true, hasTouch:true, deviceScaleFactor:3});
  const session = await page.context().newCDPSession(page);
  const errors = [];
  page.on('pageerror', e => errors.push(e.message));
  page.setDefaultTimeout(12000);
  const full = page.locator('[data-gallery-full]');
  const frame = () => page.evaluate(() => new Promise(resolve =>
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  const read = async () => {
    await frame();
    return full.evaluate(img => {
      const area = img.parentElement.getBoundingClientRect();
      const rect = img.getBoundingClientRect();
      const fit = Math.min(area.width, area.height * img.naturalWidth/img.naturalHeight, img.naturalWidth);
      return {
        scale:rect.width / fit, pageScale:window.visualViewport.scale,
        x:(area.left + area.width/2 - rect.left)/rect.width,
        y:(area.top + area.height/2 - rect.top)/rect.height,
        index:Number(document.querySelector('[data-gallery-number]').textContent),
        zoomed:img.closest('dialog').classList.contains('is-zoomed')
      };
    });
  };
  const near = (value, wanted) => assert.ok(Math.abs(value - wanted) < .012, value + ' expected near ' + wanted);
  const touch = (type, ...points) => session.send('Input.dispatchTouchEvent', {
    type:'touch' + type, touchPoints:points.map(([x, y], i) => ({x, y, id:i+1}))
  });
  const drag = async (x, y, dx, dy) => {
    await touch('Start', [x, y]);
    for (let i=1; i<=6; i++) await touch('Move', [x+dx*i/6, y+dy*i/6]);
    await touch('End');
  };
  async function pinch(cx, cy, from, to) {
    for (let i=0; i<=10; i++) {
      const radius = from + (to-from)*i/10;
      await touch(i ? 'Move' : 'Start', [cx-radius, cy], [cx+radius, cy]);
      await frame();
    }
    await touch('End');
  }
  try {
    await page.goto((process.env.MIRO_ORIGIN || 'https://miropencart.ru') + '/module/marketdesk-aliexpress',
      {waitUntil:'domcontentloaded',timeout:30000});
    await page.locator('[data-gallery-open]').tap();
    await full.waitFor();
    await page.keyboard.press('End');
    await full.waitFor();
    await page.evaluate(() => document.fonts.ready);
    await page.waitForTimeout(300);
    const first = await read();
    const box = await full.boundingBox();
    assert.ok(box.height > box.width, 'expected a tall screenshot at the end');
    const cx = box.x + box.width*.56, cy = box.y + box.height*.42;
    await pinch(cx, cy, 36, 108);
    const enlarged = await read();
    assert.ok(enlarged.zoomed);
    near(enlarged.scale,3);
    near(enlarged.pageScale,1);
    // Keep an off-center detail under the midpoint, including after many animation frames.
    const large = await full.boundingBox();
    near((cx-large.x)/large.width,.56);
    near((cy-large.y)/large.height,.42);
    await drag(cx,cy,-64,-45);
    const moved = await read();
    near(moved.x,enlarged.x+64/large.width);
    near(moved.y,enlarged.y+45/large.height);
    assert.equal(moved.index,first.index);
    await page.setViewportSize({width:746,height:280});
    const rotated = await read();
    near(rotated.scale,3);
    near(rotated.x,.5); // fits across the screen
    near(rotated.y,moved.y);
    await page.setViewportSize(portrait);
    const back = await read();
    near(back.scale,3);
    near(back.x,moved.x);
    near(back.y,moved.y);
    await pinch(cx,cy,108,36);
    assert.equal((await read()).zoomed,false);
    // Android can skip the last move and deliver both final positions on release.
    await full.evaluate((image, {cx, cy}) => {
      const send = (type, id, dx) => image.dispatchEvent(new PointerEvent(type, {
        pointerId:id, pointerType:'touch', isPrimary:id===11,
        bubbles:true, clientX:cx+dx, clientY:cy
      }));
      send('pointerdown',11,-36);
      send('pointerdown',12,36);
      send('pointermove',11,-91);
      send('pointermove',12,91);
      send('pointerup',12,108);
      send('pointerup',11,-108);
    }, {cx, cy});
    near((await read()).scale,3);
    await page.keyboard.press('0');
    await touch('Start',[100,cy],[185,cy]);
    await touch('Cancel');
    await drag(cx,cy,-22,5);
    assert.equal((await read()).index,first.index);
    await drag(cx,cy,-120,4);
    await full.waitFor();
    const next = await read();
    assert.equal(next.index,1);
    near(next.scale,1);
    near(next.pageScale,1);
    await drag(164,210,8,165);
    await page.locator('[data-gallery-dialog]').waitFor({state:'hidden'});
    assert.deepEqual(errors,[]);
    console.log('PASS focal point, pinch, pan, rotation, fit, cancellation, short and full swipes, dismiss');
  } finally { await page.close(); }
}

(async () => {
  const browser = await chromium.launch();
  try { await gallery(browser); } finally { await browser.close(); }
})().catch(err => {console.error(err); process.exitCode = 1;});
