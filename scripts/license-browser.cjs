const {chromium}=require('playwright'),assert=require('node:assert/strict');
(async()=>{
  const [site,cookies,order]=JSON.parse(require('fs').readFileSync(0,'utf8'));
  assert.equal(new URL(site).hostname,'localhost');
  const browser=await chromium.launch({executablePath:process.env.CHROME});
  try {
    const context=await browser.newContext({viewport:{width:390,height:844}});
    await context.addCookies(Object.entries(cookies).map(([name,value])=>({name,value,url:site})));
    const page=await context.newPage();
    page.setDefaultTimeout(6000);
    await page.route('**/*',route=>route.request().url().startsWith(site+'/')?route.continue():route.abort());
    await page.goto(site+'/account#licenses');
    const card=page.locator('#licenses article').filter({hasText:/indexnow/i}).first();
    await card.locator('summary').click();
    const field=card.locator('[name=test]');
    const confirm=card.locator('[name=confirm]');
    await field.fill('www.shop.ru');
    await confirm.check();
    await card.locator('button').click();
    await card.locator('[role=alert]').waitFor();
    await field.fill('test.shop.ru');
    assert.equal(await confirm.isChecked(),false);
    await confirm.check();
    await card.locator('button').click();
    await page.waitForURL(site+'/account/orders/'+order+'#domains');
    await page.locator('#domains').getByText('test.shop.ru',{exact:false}).first().waitFor();
    assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    console.log('PASS mobile binding, invalid address, confirmation reset and order view');
  }finally{await browser.close()}
})();
