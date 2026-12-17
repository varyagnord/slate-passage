const {chromium}=require('playwright'),assert=require('node:assert');
(async()=>{
const browser=await chromium.launch({executablePath:process.env.CHROME});
try{
const [site,cookies]=JSON.parse(require('fs').readFileSync(0,'utf8'));
assert(/^http:\/\/localhost:\d+$/.test(site));
const c=await browser.newContext();
await c.addCookies(Object.entries(cookies).map(([name,value])=>({name,value,url:site})));
const page=await c.newPage();page.setDefaultTimeout(4000);
await page.route('**/*',r=>r.request().url().startsWith(site+'/')?r.continue():r.abort());
page.on('pageerror',e=>console.log(e.message.slice(0,120)));
await page.goto(site+'/seller/modules');
for(const width of [1440,390,320]){
 await page.setViewportSize({width,height:width>900?1024:840});
 await page.waitForTimeout(300);

 assert.equal(width,await page.evaluate(()=>document.documentElement.scrollWidth));
}
await page.locator('.author-tools input').fill('IndexNow');
assert.equal(await page.locator('[data-phase]:visible').count(),1);
await page.locator('.author-range a').first().click();
await page.waitForURL(/days=7/);
await page.locator('.author-range [aria-current]').filter({hasText:'7 дней'}).waitFor();
console.log('After HTMX',await page.locator('[data-phase]:visible').count(),await page.locator('.author-range [aria-current]').innerText());
assert.equal(await page.locator('[data-phase]:visible').count(),1);
await page.locator('.author-tools select').selectOption('draft');
assert.equal(await page.locator('[data-phase]:visible').count(),0);
await page.goto(site+'/seller/modules/new');
assert(await page.locator('input[name=test_copy][value=true]').isChecked());
const category=await page.locator('select[name=category_id]').inputValue();
const form={category_id:category,slug:'qa-one',title:'Пример',summary:'Проверка',price:'900',content:'Описание модуля для магазина',test_copy:'false'};
let res=await c.request.post(site+'/seller/modules/new',{form,headers:{Origin:site},maxRedirects:0});
console.log('create',res.status());assert.equal(res.status(),303);
const link=res.headers()['location'];
await page.goto(site+link);
assert(await page.locator('input[name=test_copy][value=false]').isChecked());
form.test_copy='true';
res=await c.request.post(site+link,{form,headers:{Origin:site},maxRedirects:0});
assert.equal(res.status(),303);
await page.reload();
assert(await page.locator('input[name=test_copy][value=true]').isChecked());
console.log('PASS product create + edit');
}finally{await browser.close()}
})()
