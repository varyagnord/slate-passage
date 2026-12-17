const {chromium}=require('playwright'),assert=require('node:assert');
(async()=>{
const browser=await chromium.launch({executablePath:process.env.CHROME});
try{
const [site,cookies]=JSON.parse(require('fs').readFileSync(0,'utf8'));
assert.equal(new URL(site).hostname,'localhost');
const c=await browser.newContext();
await c.addCookies(Object.entries(cookies).map(([name,value])=>({name,value,url:site})));
const page=await c.newPage();page.setDefaultTimeout(4000);
await page.route('**/*',r=>r.request().url().startsWith(site+'/')?r.continue():r.abort());
page.on('pageerror',e=>console.log(e.message.slice(0,120)));
await page.goto(site+'/cart');
assert.equal(await page.locator('[data-product]').count(),2);
const main=page.locator('[data-main]');
await main.first().fill('shop.ru');
await main.last().fill('shop.ru');
await page.locator('[data-more]').first().click();
await main.nth(1).fill('www.shop.ru');
await page.locator('[data-pay]').click();
assert(await main.nth(1).getAttribute('aria-invalid'));
await main.nth(1).fill('https://www.Магазин.рф/');
let body, accept=false;
const path='/account/orders/01800000-0000-7000-8000-000000000001';
await page.route('**/cart',async r=>{
  body=JSON.parse(new URLSearchParams(r.request().postData()).get('licenses'));
  if(accept)return r.fulfill({status:200,json:{next:path}});
  await r.fulfill({status:400,json:{error:'Проверьте заказ'}})
});
await page.locator('[data-pay]').click();
await page.getByText('Проверьте заказ',{exact:true}).waitFor();
assert.equal(await main.first().inputValue(),'shop.ru');
assert.equal(body.length,3);assert.equal(body[0].main,'shop.ru');assert.equal(body[2].main,'shop.ru');
assert.equal(body[1].main,'xn--80aairftm.xn--p1ai');
assert(!await page.locator('[data-pay]').isDisabled());
accept=true;
await page.route(site+path,r=>r.fulfill({status:200,body:'order'}));
await page.locator('[data-pay]').click();
await page.waitForURL(site+path);
console.log('PASS domain normalization, repeated per module, inline feedback on 400, retained form');
}finally{await browser.close()}
})()
