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
await page.goto(site+'/account');
await page.locator('.buyer-tabs a[href="#orders"]').click();
assert(await page.locator('#orders').isVisible());
assert(!await page.locator('#library').isVisible());
await page.goBack();
await page.locator('#library').waitFor();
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
const testDomain=page.locator('[data-test]').first();
assert(await testDomain.isVisible());
await testDomain.fill('www.shop.ru');
await page.locator('[data-pay]').click();
assert(await testDomain.getAttribute('aria-invalid'));
await testDomain.fill('https://www.stage.shop.ru/');
let body, accept=false;
const path='/account/orders/01800000-0000-7000-8000-000000000001';
await page.route('**/cart',async r=>{
  body=JSON.parse(new URLSearchParams(r.request().postData()).get('licenses'));
  if(accept==='conflict')return r.fulfill({status:409,json:{pending:path,error:'Лицензия уже в заказе'}});
  if(accept)return r.fulfill({status:200,json:{next:path,widget:true}});
  await r.fulfill({status:400,json:{error:'Проверьте заказ'}})
});
await page.locator('[data-pay]').click();
await page.getByText('Проверьте заказ',{exact:true}).waitFor();
assert.equal(await main.first().inputValue(),'shop.ru');
assert.equal(body[0].test,'stage.shop.ru');assert.equal(body.length,3);assert.equal(body[0].main,'shop.ru');assert.equal(body[2].main,'shop.ru');
assert.equal(body[1].main,'xn--80aairftm.xn--p1ai');
assert(!await page.locator('[data-pay]').isDisabled());
accept='conflict';
await page.locator('[data-pay]').click();
const existing=page.locator('[data-cart-error] a');
await existing.waitFor();
assert.equal(await existing.getAttribute('href'),path);
assert.equal(await main.first().inputValue(),'shop.ru');
accept=true;
const sdk='https://widget.cloudpayments.ru/bundles/cloudpayments.js';
let intents=0,loads=0;
await page.route(sdk,r=>{
  loads++;
  return r.fulfill({contentType:'text/javascript',body:`window.cp={CloudPayments:class{
    start(intent){
      window.started=(window.started||0)+1;
      window.intent=intent;
      return new Promise((resolve,reject)=>window.closeWidget=reject);
    }
  }}`});
});
await page.route(site+path,r=>{
  if(r.request().method()==='GET')return r.fulfill({status:200,body:'order'});
  assert.equal(r.request().headers()['x-miro-widget'],'1');
  intents++;
  return r.fulfill({json:{externalId:path.split('/').pop(),amount:3000}});
});
assert.equal(loads,0);
await page.locator('[data-pay]').click();
await page.waitForFunction(()=>window.started===1);
assert.equal(page.url(),site+'/cart');
assert.equal(await page.evaluate(()=>window.intent.amount),3000);
await page.evaluate(()=>document.querySelector('[data-unified]').requestSubmit());
await page.evaluate(()=>{window.closeWidget()});
await page.waitForURL(site+path);
assert.equal(intents,1);
assert.equal(loads,1);
console.log('PASS one direct widget, duplicate submit blocked, cancellation returns to order');
for(const widget of [false,true]){
  const fallback=await c.newPage();
  let attempts=0;
  await fallback.route('**/*',r=>{
    const url=r.request().url();
    if(url===sdk){attempts++;return r.abort()}
    if(!url.startsWith(site+'/'))return r.abort();
    if(url===site+'/cart' && r.request().method()==='POST')return r.fulfill({json:{next:path,widget}});
    if(url.startsWith(site+path))return r.fulfill({status:200,body:'order'});
    return r.continue();
  });
  await fallback.goto(site+'/cart');
  for(const field of await fallback.locator('[data-main]').all())await field.fill('shop.ru');
  await fallback.locator('[data-pay]').click();
  await fallback.waitForURL(site+path+(widget?'?payment=unavailable':''),{timeout:5000});
  assert.equal(attempts,widget?1:0);
  await fallback.close();
}
console.log('PASS hosted mode, SDK failure falls back without automatic payment');
console.log('PASS domain normalization, repeated per module, inline feedback on 400, retained form');
}finally{await browser.close()}
})()
