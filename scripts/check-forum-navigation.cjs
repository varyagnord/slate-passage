// Read-only Chromium smoke check. Set FORUM_ORIGIN and PLAYWRIGHT_CORE.
const assert = require('node:assert/strict');
const { chromium } = require(process.env.PLAYWRIGHT_CORE || 'playwright-core');
const origin = process.env.FORUM_ORIGIN || 'http://localhost:18587';
(async () => {
  const browser = await chromium.launch({executablePath:process.env.CHROMIUM});
  try {
    for(const width of [1440,390]) {
      const page = await browser.newPage({viewport:{width,height:960}});
      const errors = [];
      page.on('pageerror', e => errors.push(e.message));
      page.setDefaultTimeout(7500);
      const path='/forum/ocstore-3';
      await page.goto(origin+path);
      async function verify(active) {
        await page.waitForFunction(text => document.querySelector('.forum-tab.is-active')?.textContent.trim()===text, active);
        assert.equal(await page.locator('h1').count(),1);
        assert.equal(await page.locator('#forum-feed').count(),1);
        assert.equal(await page.locator('#forum-feed .forum-wrap, #forum-feed .forum-toolbar').count(),0);
        assert.equal(await page.locator('.forum-kpi-line strong').first().textContent(),await page.locator('.forum-cat-link.is-current .forum-cat-count').textContent());
        assert.deepEqual(errors,[]);
      }
      await verify('Все');
      for(const [key,text] of [['unanswered','Без ответа'],['solved','Решённые'],['popular','Популярные'],['active','Активные'],['','Все']]) {
        await page.getByText(text,{exact:true}).and(page.locator('.forum-tab')).click();
        await verify(text);
        if (key === 'unanswered' && process.env.FORUM_SCREENSHOTS)
          await page.screenshot({path:require('node:path').join(process.env.FORUM_SCREENSHOTS,'forum-'+width+'.png')});
        assert.equal(new URL(page.url()).searchParams.get('filter') || '',key);
      }
      await page.goBack();
      await verify('Активные');
      await page.goForward();
      await verify('Все');
      const search=page.locator('.forum-controls input[type=search]');
      await search.fill('zzzzforum999');
      await page.waitForURL(/q=zzzzforum999/);
      await page.locator('.forum-empty').waitFor();
      await page.locator('.forum-controls select').selectOption('OpenCart 4.1');
      await page.waitForURL(/build=OpenCart(\+|%20)4.1/);
      await page.locator('.forum-tab').nth(2).click();
      await verify('Без ответа');
      assert.equal(await search.inputValue(),'zzzzforum999');
      assert.equal(await page.locator('.forum-controls select').inputValue(),'OpenCart 4.1');
      await page.reload();
      await verify('Без ответа');
      await page.close();
      console.log('PASS',width,'tabs, counters, history, live search, build and reload');
    }
  } finally { await browser.close(); }
})().catch(err=>{console.error(err);process.exitCode=1;});
