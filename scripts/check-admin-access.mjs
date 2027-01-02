// Runs against a disposable Docker network and database. Set PLAYWRIGHT_CORE
// to the installed package path and CHROMIUM to a Chromium executable.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { createRequire } from 'node:module';
import { createServer } from 'node:net';
import { setTimeout as sleep } from 'node:timers/promises';

const { chromium } = createRequire(import.meta.url)(process.env.PLAYWRIGHT_CORE || 'playwright-core');
const name = 'miro-access-' + randomBytes(5).toString('hex');
const db = name + '-db', smtp = name + '-mail', app = name + '-app';
const password = () => randomBytes(24).toString('base64url');
function docker(args, input) {
  return execFileSync('docker', args, { input, encoding: 'utf8', stdio: ['pipe', 'pipe', 'pipe'] }).trim();
}
function sql(query) {
  return docker(['exec', '-i', db, 'psql', '-XqAt', '-v', 'ON_ERROR_STOP=1', '-U', 'postgres', '-d', 'market'], query);
}
async function waitFor(fn) {
  for (let i = 0; i < 80; i++) {
    try { if (await fn()) return; } catch {}
    await sleep(500);
  }
  throw Error('Fixture readiness timeout');
}
const listener = createServer();
await new Promise(resolve => listener.listen(0, '127.0.0.1', resolve));
const port = listener.address().port;
await new Promise(resolve => listener.close(resolve));
const site = 'http://localhost:' + port;
const list = '/admin/security/administrators';
let browser;
async function actor() {
  const page = await browser.newPage();
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  await cdp.send('WebAuthn.addVirtualAuthenticator', {options: {protocol:'ctap2',transport:'internal',hasResidentKey:true,hasUserVerification:true,isUserVerified:true,automaticPresenceSimulation:true}});
  return page;
}
function post(page, path, form) {
  return page.request.post(site + path, {form, headers:{Origin:site}, maxRedirects:0});
}
async function enroll(page, code) {
  if (code) await page.locator('[name=code]').fill(code);
  await page.locator('#admin-passkey-form button:not(.staff-help-trigger)').click();
  await page.locator('#passkey-continue').waitFor();
  assert.equal(await page.locator('#passkey-codes li').count(), 6);
  await page.locator('#passkey-continue').click();
  await page.waitForURL(site+'/admin');
}
try {
  docker(['network','create','--subnet', process.env.TEST_SUBNET || '192.0.2.128/28',name]);
  docker(['run','-d','--network',name,'--network-alias','db','--name',db,'-e','POSTGRES_DB=market','-e','POSTGRES_PASSWORD=fixture','pgvector/pgvector:0.8.7-pg19-bookworm']);
  docker(['run','-d','--network',name,'--network-alias','mailpit','--name',smtp,'-p','127.0.0.1::8025','axllent/mailpit:latest']);
  await waitFor(()=>sql('select 1')==='1');
  docker(['run','-d','--network',name,'--name',app,...(process.env.TEST_BINARY?['-v',process.env.TEST_BINARY+':/app/miropencart-app:ro']:[]),'-p','127.0.0.1:'+port+':8080','-e','PRIMARY_ORIGIN='+site,'-e','DOCS_ORIGIN=http://docs.localhost:'+port,'-e','DATABASE_URL=postgres://postgres:fixture@db/market',...(process.env.BLOG_FIXTURE?['-e','WATERMARK_MASTER_KEY='+randomBytes(32).toString('base64')]:[]),'-e','RELEASE_DIR=/app/releases','-e','MONITOR_DIR=/app/monitor','-e','SMTP_HOST=mailpit','-e','SMTP_PORT=1025','-e','SMTP_TLS=local','-e','AUTH_SETTINGS_KEY='+randomBytes(32).toString('base64url'),'-e','PAYOUT_AUTO_RESERVE='+(process.env.PAYOUT_AUTO_FIXTURE==='1'?'1':'0'),'-e','PAYOUT_MANUAL_PILOT='+ (process.env.PAYOUT_FIXTURE==='1'?'1':'0'),...(process.env.NPD_FIXTURE==='1'?['-e','NPD_KKT_API_SECRET=npd-kkt-fixture-secret','-e','NPD_ACQUIRING_PUBLIC_ID=npd-cp-fixture','-e','NPD_ACQUIRING_API_SECRET=npd-cp-fixture-secret']:[]),process.env.TEST_IMAGE || 'miropencart:staff-identity']);
  await waitFor(async ()=>(await fetch(site+'/readyz')).ok);
  const ownerPass = password();
  docker(['exec','-i',app,'/app/miropencart-app','set-admin-password','alfa_it'],ownerPass);
  browser = await chromium.launch({executablePath:process.env.CHROMIUM || '/usr/bin/chromium-browser',args:['--no-sandbox']});
  const owner = await actor();
  await owner.goto(site+'/admin/login');
  await owner.locator('#login').fill('alfa_it');
  await owner.locator('#password').fill(ownerPass);
  await owner.locator('form[action="/admin/login"] button:not([type=button])').click();
  await owner.waitForURL(site+'/admin');
  if (process.env.BLOG_FIXTURE) {
    const {checkBlog}=await import('./tests/blog-publications.mjs');
    await checkBlog({owner,site,sql,post,actor,app,docker,output:process.env.BLOG_FIXTURE});
  } else if (process.env.GROWTH_FIXTURE) {
    const dir=process.env.GROWTH_FIXTURE, tag='growth';
    const report=await owner.goto(site+'/admin/growth');
    console.log("report",report.status(),report.headers()['cache-control']);
    assert.equal(report.status(),200);
    assert.ok(report.headers()['cache-control'].includes('no-store'));
    assert.equal(await owner.locator('h1').innerText(),'Рост маркетплейса');
    await owner.screenshot({path:dir+'/report.png',fullPage:true});
    const outsider=await actor();
    assert.notEqual((await outsider.request.get(site+'/admin/growth',{maxRedirects:0})).status(),200);
    await outsider.goto(site+'/en/authors/apply');
    assert.match(await outsider.locator('h1').innerText(),/Sell/);
    await outsider.goto(site+'/catalog?q=shippingnonexistent999');
    assert.equal(await outsider.locator('[data-growth-miss]').count(),1);
    await outsider.goto(site+'/authors');
    assert.equal(await outsider.getByText('Опубликованных модулей пока нет.').count(),0);
    await outsider.close();
    for(const w of [1440,390,320]){
      const pg=await actor(); await pg.setViewportSize({width:w,height:1000});
      for(const [i,path] of ['', 'authors/apply'].entries()){
        await pg.goto(site+'/'+path);await pg.evaluate(()=>document.fonts.ready);await pg.waitForTimeout(300);
        console.log('screen',w,i,await pg.evaluate(()=>[document.body.scrollWidth,document.querySelector('h1')?.innerText]));
        await pg.screenshot({path:dir+'/'+tag+i+w+'.png',fullPage:true});
        assert.ok(await pg.evaluate(()=>document.body.scrollWidth<=innerWidth));
        if(i===1){
          const fields=pg.locator('[data-estimate] input');
          await fields.nth(1).fill('3',{timeout:3000});await pg.locator('[data-estimate] select').selectOption('20');
          assert.equal((await pg.locator('.estimate strong').innerText()).replace(/\D/g,''),'4800');
          await fields.first().fill('-1');assert.equal(await pg.locator('.estimate strong').innerText(),'—');
        }else{
          await pg.locator('#task-query').fill('IndexNow');
          await pg.locator('.task-search>.primary-button').click();
          await pg.waitForURL(/catalog.*IndexNow/,{timeout:5000});
        }
      }
      await pg.close();
    }
    await owner.goto(site+'/seller/modules/new');
    console.log('editor',owner.url(),await owner.locator('[data-batch]').count());
    assert.equal(await owner.locator('[data-batch]').count(),1);
    {
      await owner.locator('[data-batch] > summary').click();
      const f=owner.locator('[data-batch] input[type=file]');
      const upload=rows=>f.setInputFiles({name:'data.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(rows))});
      const item={slug:'unique-draft-one',title:'Проверка',summary:'Проверка полей',content:'Тестовый черновик',price:'900'};
      await upload([item,item]); await owner.waitForFunction(()=>document.querySelector('[data-batch] [data-rows-list]').textContent.includes('Строка'));
      await upload([item,{...item,slug:'unique-draft-two',title:'Второй модуль'}]);
      await owner.waitForFunction(()=>document.querySelectorAll('[data-batch] [data-rows-list] input[type=checkbox]:checked').length===2);
      await owner.locator('[data-batch] [data-category]').selectOption({index:1});
      const start = owner.locator('[data-batch] [data-start]');
      assert.ok(await start.isDisabled());
      await owner.locator('[data-batch] [data-rights]').check();
      await start.click();
      await waitFor(()=>sql("select count(*) from import_rows where external_id like 'unique-draft-%' and phase='saved'")==='2');

      assert.equal(sql("select count(*) from modules where slug like 'unique-draft-%' and status='draft'"),'2');
    }
    console.log('GROWTH PASS');

  }

  if (process.env.MAIL_EDITOR_FIXTURE==='1') {
    // Independent of the actual mailbox and all outbound distribution channels.
    await owner.route('**/*',r=>new URL(r.request().url()).origin===site ? r.continue() : r.abort());
    sql("UPDATE editorial_mailbox SET owner_id=(SELECT id FROM users WHERE username='alfa_it')");
    const content=JSON.stringify({
      title:'Пробный материал',excerpt:'Оформление из письма',
      content:'## Важное\n\nФраза **жирным** и *курсивом*.\n\nЕщё абзац\n\n| Вид | Цена |\n| --- | --- |\n| Доставка | 133 ₽ |\n\n1. Один\n2. Два'
    });
    for(const kind of ['blog','news']){
      const [letter,draft]=sql(`WITH d AS (
        INSERT INTO ai_blog_drafts(author_id,topic,content,source_lang,status)
        SELECT id,'Задание','${content}'::jsonb,'ru','ready' FROM users WHERE username='alfa_it'
        RETURNING id,author_id)
        INSERT INTO editorial_letters(owner_id,fingerprint,status,draft_id,destination)
        SELECT author_id,'sample-${kind}','done',id,'${kind}' FROM d RETURNING id,draft_id`).split('|');
      assert.ok(letter&&draft);
      const url=kind==='blog'?'/admin/blog?draft='+draft:'/admin/news?letter='+letter;
      assert.equal((await owner.goto(site+'/admin/newsroom/mail')).status(),200);
      const link=owner.locator('.desk article a[href="'+url+'"]');
      await link.focus();
      await owner.keyboard.press('Shift+Tab');
      await owner.keyboard.press('Tab');
      assert.ok(await link.evaluate(el=>el.matches(':focus-visible')));
      await owner.keyboard.press('Enter');
      await owner.waitForURL(site+url);
      if(kind==='news'){
        const redirect=await owner.request.get(site+'/admin/blog?draft='+draft,{maxRedirects:0});
        assert.equal(redirect.status(),303);
        assert.equal(redirect.headers().location,url);
      }
      const input=owner.locator('textarea[name=content]');
      await input.evaluate(el=>el.parentElement.scrollIntoView({block:'center'}));
      const editor=owner.locator('.ProseMirror:has(h2)');
      await editor.waitFor({timeout:8000});
      assert.ok(await input.evaluate(el=>el.hidden&&el.hasAttribute('data-enhanced')));
      for(const tag of ['strong','em','table','ol','h2'])assert.equal(await editor.locator(tag).count(),1);
      await editor.locator('h2').click();
      await owner.keyboard.press('End');
      await owner.keyboard.insertText(' ✔');
      const extended = '\n\n> [!NOTE]\n> Текст со сноской[^a].\n\n- [x] Готово\n- [ ] Проверить\n\n| Слева | Справа |\n| :--- | ---: |\n| A | 12 |\n\nТермин\n: ==Подсветка==\n\n[^a]: Описание сноски.';
      const value = await input.inputValue()+extended;
      await input.evaluate((el,text)=>{
        el.value=text;
        el.dispatchEvent(new Event('input',{bubbles:true}));
      },value);
      await input.waitFor({state:'visible', timeout:5000});
      assert.equal(await input.inputValue(),value);
      const toggle=owner.locator('[data-preview-toggle]');
      await toggle.focus();
      await owner.keyboard.press('Enter');
      const preview=owner.locator('[data-preview-content]');
      await preview.locator('.ed-note').waitFor({timeout:5000});
      const checkMarkup=async root=>{
        for(const tag of ['.ed-label','.ed-note','#ed-ref-1','a[href="#ed-note-1"]','a[href="#ed-ref-1"]','td.ed-right','.ed-done','.ed-todo','dd mark']) {
          assert.equal(await root.locator(tag).count(),1,kind+' '+tag);
        }
        assert.equal(await root.locator('input').count(),0);
      };
      await checkMarkup(preview);
      assert.equal(await input.inputValue(),value);
      assert.equal(sql("SELECT num_nonnulls(released_post,released_news) FROM editorial_letters WHERE id='"+letter+"'"),'0');
      // Blog preview replaces the editor. Return through the visible control.
      await owner.locator('[data-writing-preview]').getByRole('button',{name:'Вернуться к тексту'}).click();
      assert.equal(await toggle.getAttribute('aria-expanded'),'false');
      assert.equal(await input.evaluate(el=>el===document.activeElement),true);
      await input.fill(value+'\n\nЕщё одна строка.');
      assert.equal(await toggle.getAttribute('aria-expanded'),'false');
      const fields=await input.evaluate(el=>Object.fromEntries(new FormData(el.form)));
      assert.ok(fields.content.includes('Важное ✔'));
      for(const name of ['announce','publish_dzen_rss','publish_tg','publish_vk','publish_max'])delete fields[name];
      fields.slug='mail-e2e-'+kind;
      if(kind==='news') Object.assign(fields,{action:'publish',dzen_mode:'off'});
      else fields.dzen='off';
      const submit=()=>post(owner,'/admin/'+kind,fields);
      assert.equal((await submit()).status(),303);
      assert.equal((await owner.goto(site+'/'+kind+'/'+fields.slug)).status(),200);
      const story=owner.locator('article').filter({hasText:'Важное ✔'});
      for(const tag of ['strong:not(.ed-label)','em','ol','h2'])assert.equal(await story.locator(tag).count(),1);
      assert.equal(await story.locator('table').count(),2);
      assert.equal(await story.locator('table').first().locator('td').last().innerText(),'133 ₽');
      await checkMarkup(story);
      await owner.setViewportSize({width:390,height:844});
      await owner.evaluate(()=>document.fonts.ready);
      assert.ok(await story.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
      await owner.setViewportSize({width:1280,height:720});
      assert.equal(sql("SELECT num_nonnulls(released_post,released_news) FROM editorial_letters WHERE id='"+letter+"'"),'1');
      assert.ok((await submit()).status()>=400);
      console.log('PASS mail, rich editor, publication and duplicate guard',kind);
    }
  } else if (process.env.PRESS_FIXTURE==='1') {
    await (async () => {
      owner.setDefaultTimeout(4500);
      console.log('links',sql("select kind,count(*) from press_links group by 1"));
      const mod=sql("select id from modules where status='published' and not is_demo order by id limit 1");
      sql("update newsroom set owner_id=(select id from users where username='alfa_it');update modules set current_version='9.9.9' where id='"+mod+"';");
      for (let path of ['admin/specs','admin/autopublish/vk','admin/blog/desk','admin/newsroom','admin/blog','admin/modules/new','admin/modules/'+mod,'blog/opencart-cache-checklist','en/blog/opencart-cache-checklist','es/blog/opencart-cache-checklist']) {
       const res=await owner.goto(site+'/'+path);
       console.log(path,res.status(),(await owner.locator('h1').allTextContents()).join().slice(0,40));
       assert.equal(res.status(),200);
       if(path==='admin/blog/desk'){
         await owner.locator('details').filter({hasText:'Автоматизация и новости модулей'}).first().locator('summary').first().click();
         await owner.locator('[name=plans]').check();
         await owner.getByRole('button',{name:'Сохранить настройки'}).click();
         assert.equal(sql('select plans from press_settings'),'t');
       }
       if(path==='admin/specs'&&res.ok()){
        await owner.locator('form[method="post"] [placeholder="Например, СУБД"]').fill('СУБД');
        await owner.getByRole('button',{name:'Добавить характеристику'}).click();
        const g=owner.locator('section').filter({hasText:'СУБД'}).last();
        await g.locator('[name=label]').fill('PostgreSQL 19');await g.getByRole('button').click();
        console.log('dictionary',sql("select count(*) from spec_options where label='PostgreSQL 19'"));
       }
       if(path.startsWith('admin/modules/') && await owner.locator('[href="#specifications"]').count()){
        await owner.locator('[href="#specifications"]').click();
        await owner.locator('[data-spec]').last().evaluate(e=>e.checked=true);
        console.log('options',await owner.evaluate(()=>new FormData(document.getElementById('product-card')).get('specs')));
       }
       if(path.startsWith('admin/'))for(const width of [1440,390]){
        await owner.setViewportSize({width,height:900});await owner.waitForTimeout(140);
        console.log(width,await owner.evaluate(()=>document.documentElement.scrollWidth));
        await owner.evaluate(()=>scrollTo(0,0));assert.equal(await owner.evaluate(()=>document.documentElement.scrollWidth),width);
       }
      }
      const slug=sql("select slug from modules where id='"+mod+"'");
      await owner.goto(site+'/admin/modules/'+mod+'#specifications');
      const response=await owner.evaluate(async()=>{
       const f=document.getElementById('product-card');

       const choices=f.querySelectorAll('[data-spec]'); choices[choices.length-1].checked=true;
       const body=new URLSearchParams(new FormData(f));
       const post=async()=>{let resp=await fetch(f.action,{method:'POST',body,headers:{'X-Module-Editor':'1'}});return [resp.status,(await resp.text()).slice(0,125)]};
       const good=await post();body.set('specs','[99999999]');const bad=await post(); return {good,bad}
      });

      assert.equal(response.good[0],200);assert.equal(response.bad[0],400);
      for(const prefix of ['', '/en','/es']){
       let res=await owner.goto(site+prefix+'/module/'+slug);await owner.locator('[data-module-tab=specs]').click();await owner.waitForTimeout(140);assert.equal(res.status(),200);assert.ok((await owner.locator('body').innerText()).includes('PostgreSQL 19'));
      }
      console.log('spec persisted',sql("select count(*) from module_specs where module_id='"+mod+"'"));
      console.log('plan',sql("begin;update press_settings set plans=true;update ai_blog_drafts set created_at=now()-interval '2 days';insert into editorial_plan(author_id,topic,due) select owner_id,'Как подключить СБП к кассе',current_date from newsroom;"+(await import('node:fs')).readFileSync('crates/app/src/services/press_plan.sql','utf8')+";select count(*) from editorial_plan where topic='Как подключить СБП к кассе' and draft_id is not null;rollback;"));
      await waitFor(()=>sql("select count(*) from press_events where version='9.9.9' and handled and news_id is not null")==='1');
      assert.equal(sql("select count(*) from module_specs where module_id='"+mod+"'"),'1');
      assert.equal(sql("select count(*) from press_events where version='9.9.9' and handled and news_id is not null"),'1');
      console.log('events',sql("select kind,handled,news_id is not null from press_events where version='9.9.9'"));
    })();
    console.log('PASS press desk, specifications and release draft');
  } else {
  const cabinet=await owner.request.get(site+'/seller/modules');
  assert.equal(cabinet.status(),200);
  assert.match(await cabinet.text(),/href="\/admin"/);
  console.log('PASS owner password login and author cabinet');
  for(const path of ['/forum','/forum/ocstore-3','/catalog','/exchange']){
    const userPage=await owner.request.get(site+path);
    assert.equal(userPage.status(),200);
    assert.match(await userPage.text(),/class="account-menu-item" href="\/admin"/);
    const guestPage=await fetch(site+path);
    assert.doesNotMatch(await guestPage.text(),/class="account-menu-item" href="\/admin"/);
  }
  console.log('PASS privileged menu and guest isolation on forum, category, catalog and exchange');
  await owner.goto(site+'/admin/exchange');
  const exchangeForm=owner.locator('form[action="/admin/exchange/settings"]');
  await exchangeForm.waitFor({timeout:5000});
  const intake=exchangeForm.locator('[name=enabled]');
  const publicExchange=await browser.newPage();
  const testBuyer=await browser.newPage({viewport:{width:390,height:900}});
  const fixtureSession=randomBytes(32);
  sql(`INSERT INTO users(username,display_name,ref_code) VALUES('fixture_market','Тестовый покупатель','market-fixture'); INSERT INTO customer_sessions SELECT decode('${createHash('sha256').update(fixtureSession).digest('hex')}','hex'),id,now()+interval '1 hour',now()+interval '1 hour' FROM users WHERE username='fixture_market'`);
  await testBuyer.context().addCookies([{url:site,name:'miropencart-customer',value:fixtureSession.toString('base64url')}]);
  const task={title:'Проверить скорость магазина',summary:'Ускорить открытие карточки товара на телефоне',category:'speed-cwv',budget_min_rub:'500',budget_max_rub:'900',deadline_days:'10',settlement_mode:'agent_transfer'};
  for(const enabled of [false,true]) {
    await intake.setChecked(enabled);
    const saved=owner.waitForResponse(r=>r.url().endsWith('/admin/exchange/settings'));
    await exchangeForm.locator('button[type=submit]').click();
    assert.ok([200,303].includes((await saved).status()));
    for(const width of [1440,390]) {
      await publicExchange.setViewportSize({width,height:960});
      await publicExchange.goto(site+'/exchange');
      assert.equal(await publicExchange.locator('h1').count(),1);
      assert.equal(await publicExchange.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
      assert.equal((await publicExchange.locator('main').innerText()).includes('приостановлен'),!enabled);
    }
    if (enabled) {
      // A new installation offers invoices. A forged request for disabled card intake must fail.
      assert.equal(sql('select invoice_enabled and not card_enabled from exchange_settings'),'t');
      assert.equal((await post(testBuyer,'/exchange/tasks',{...task,settlement_mode:'b2c_cloudpayments'})).status(),400);
    }
    const sent=await post(testBuyer,'/exchange/tasks',task);
    if (!enabled) assert.ok([400,403].includes(sent.status()),'disabled intake '+sent.status());
    else {
      assert.equal(sent.status(),303);
      assert.equal(sql("select count(*) from exchange_tasks where category='speed-cwv' and title='Проверить скорость магазина'"),'1');
      await testBuyer.goto(site+'/exchange/new?module=tbank-acquiring&service=install');
      assert.equal(await testBuyer.locator('main .exchange-card a[href="/module/tbank-acquiring"]').count(),1);
      assert.equal(await testBuyer.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
      await testBuyer.goto(site+'/exchange/new?module=not-a-real-module&service=install');
      assert.equal(await testBuyer.locator('main .exchange-card a[href="/module/tbank-acquiring"]').count(),0);
      await testBuyer.goto(site+'/exchange/new?category=speed-cwv');
      assert.equal(await testBuyer.locator('#exchange-create-form select[name=category]').inputValue(),'speed-cwv');
      assert.equal(await testBuyer.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
      if (process.env.EXCHANGE_PREVIEWS) await testBuyer.screenshot({path:process.env.EXCHANGE_PREVIEWS+'/buyer.png',fullPage:true});
    }
    await owner.reload();
    assert.equal(await intake.isChecked(),enabled);
  }
  assert.equal(sql('select count(*) from exchange_settings_history'),'2');
  if (process.env.EXCHANGE_PREVIEWS) await owner.screenshot({path:process.env.EXCHANGE_PREVIEWS+'/admin.png',fullPage:true});
  const upload=(buffer,area='customer')=>testBuyer.request.post(site+'/profile/photo/'+area,{headers:{Origin:site},multipart:{photo:{name:'pic.png',mimeType:'image/png',buffer}},maxRedirects:0});
  const sample=await testBuyer.screenshot({clip:{x:0,y:0,width:96,height:96}});
  assert.equal((await upload(Buffer.from('<svg/>'))).status(),400);
  assert.ok([401,403].includes((await upload(sample,'staff')).status()));
  assert.equal((await upload(sample)).status(),303);
  await testBuyer.goto(site+'/profile/photo/customer');
  const url=await testBuyer.locator('main img[src^="/photos/"]').first().getAttribute('src',{timeout:3000});
  assert.equal((await publicExchange.request.get(site+url)).headers()['content-type'],'image/avif');
  assert.ok(await testBuyer.locator('a[href="/admin"]').count());
  const taskSlug=sql("select slug from exchange_tasks where title='Проверить скорость магазина'");
  await testBuyer.goto(site+"/exchange/tasks/"+taskSlug);
  assert.ok(await testBuyer.locator('main img[src^="'+url.split('?')[0]+'"]').count(),"shared task photo");
  for(const w of [32,64,96,192]){
    const image=await publicExchange.request.get(site+url.split('?')[0]+'?w='+w);
    assert.equal(image.headers()['content-type'],'image/avif');
    const data=await image.body();
    assert.equal(data.toString('ascii',4,12),'ftypavif');
    assert.equal(await testBuyer.evaluate(async bytes=>{
      const img=new Image();img.src='data:image/avif;base64,'+bytes;await img.decode();return img.naturalWidth;
    },data.toString('base64')),w);
  }
  const topicPath=sql("select '/forum/'||c.slug||'/'||t.slug from forum_topics t join forum_categories c on c.id=t.category_id where not t.locked and not t.hidden limit 1");
  if (topicPath) {
    await testBuyer.goto(site+topicPath);
    await testBuyer.locator('#topic-body').evaluate(el=>{
      const range=document.createRange();range.selectNodeContents(el.querySelector('p')||el);
      const sel=getSelection();sel.removeAllRanges();sel.addRange(range);
    });
    const quote=testBuyer.locator('.forum-selection button').first();
    await quote.waitFor({timeout:4000});
    assert.match(await quote.innerText(),/Цитировать/);
    await quote.click();
    assert.ok((await testBuyer.locator('[data-reply-quote-input]').inputValue()).length);
    const editor=testBuyer.locator('[data-forum-reply-form] [data-forum-textarea]');
    await editor.focus();
    const rich=testBuyer.locator('[data-forum-reply-form] .ProseMirror[contenteditable=true]');
    await rich.waitFor({timeout:6000});
    await rich.click();
    await rich.press('Control+a');
    await testBuyer.keyboard.insertText('Текст');
    await rich.press('Control+a');
    await rich.press('Control+b');
    assert.equal(await editor.inputValue(),'**Текст**');
    const reply=await testBuyer.locator('[data-forum-reply-form]').evaluate(el=>Object.fromEntries(new FormData(el)));
    assert.equal((await post(testBuyer,topicPath,{...reply,quoted_excerpt:'forged-quote-123'})).status(),400);
    assert.equal((await post(testBuyer,topicPath,reply)).status(),303);
    await testBuyer.goto(site+topicPath);
    assert.ok(await testBuyer.locator('.forum-quote-ref').count());
    assert.ok(await testBuyer.locator('main img[src^="'+url.split('?')[0]+'"]').count());
    console.log('PASS quote selection and keyboard formatting');
  }
  assert.equal((await post(testBuyer,'/profile/photo/customer/delete',{})).status(),303);
  assert.equal((await publicExchange.request.get(site+url)).status(),404);
  console.log('PASS profile AVIF, role isolation, deletion, admin sign-in link');
  await testBuyer.close();
  await publicExchange.close();
  console.log('PASS exchange intake, audit, desktop and narrow viewport');
  if (process.env.SUBSCRIPTION_FIXTURE==='1') {
    const id=sql("select m.id from modules m join users u on u.id=m.seller_id where u.username='alfa_it' limit 1");
    assert.match(id,/^[a-f0-9-]{36}$/);
    const path='/admin/modules/'+id;
    const values={code:'monthly-test',title:'Тариф с поддержкой',billing_model:'active_license',interval_unit:'monthly',price_rub:'990',support_rub:'290'};
    for(const bad of [{support_rub:'991'},{support_rub:'-1'},{code:'bad/'},{price_rub:'99'},{title:' '}]){
      assert.equal((await post(owner,path+'/subscriptions',{...values,...bad})).status(),400);
    }
    await owner.goto(site+path+'/integrations');
    const form=owner.locator('#subscriptions form:has([name=interval_unit])');
    for (const [k,v] of Object.entries(values)){
      const field=form.locator('[name="'+k+'"]');
      if(['billing_model','interval_unit'].includes(k)) await field.selectOption(v);
      else await field.fill(v);
    }
    await form.locator('button[type="submit"]').click();
    await owner.locator('#subscriptions article').filter({hasText:values.title}).waitFor({timeout:8000});
    const preview=await owner.locator('#subscriptions').innerText();
    assert.match(preview,/РИД, полный расчёт · 700 ₽/);
    assert.match(preview,/предоплата 100% · 290 ₽/);
    const offer={service:'strizh',title:'Поддержка Стриж',scope:'Две консультации в месяц',price_1:'500',price_3:'1200',price_7:'3100',price_12:'6000',enabled:'yes'};
    assert.equal((await post(owner,path+'/support',{...offer,price_7:'5000'})).status(),400);
    assert.equal((await post(owner,path+'/support',offer)).status(),303);
    assert.equal((await post(owner,path+'/support',offer)).status(),400);
    await owner.reload();
    assert.match(await owner.locator('#subscriptions').innerText(),/экономия 300 ₽/);
    assert.equal(sql("select count(*) from module_subscription_plans where service_code='strizh' and support_schedule='monthly' and price_kopecks=support_kopecks"),'4');
    assert.equal((await post(owner,path+'/support',{...offer,replace:'yes',price_7:''})).status(),303);
    assert.equal(sql("select count(*) from module_subscription_plans where service_code='strizh' and enabled"),'3');
    assert.equal((await owner.goto(site+'/admin/payments/refunds')).status(),200);
    assert.equal((await owner.goto(site+'/admin/payments/support')).status(),200);
    assert.equal((await owner.goto(site+'/admin/exchange/transfers')).status(),200);
    console.log('PASS grouped support, discounts, removal, refund screen');
    assert.equal(sql("select count(*) from module_subscriptions"),'0');
    console.log('PASS subscription price split, invalid inputs, seller preview and no implicit charges');
    await owner.goto(site+'/admin');
  }
  if (process.env.WORKSPACE_FIXTURE==='1') {
    const {checkAdminWorkspace}=await import('./check-admin-workspace.mjs');
    await checkAdminWorkspace({owner,site,post,sql,mail:'http://'+docker(['port',smtp,'8025/tcp'])});
  }
  if (process.env.PAYOUT_FIXTURE==='1') {
    const {checkCommunityRouting}=await import('./check-community-routing.mjs');
    await checkCommunityRouting({owner,site,sql,post});
    const {checkPayouts}=await import('./check-payouts.mjs');
    await checkPayouts({owner,ownerPass,site,db,app,post,docker,sql,enroll});
  } else {
  await owner.goto(site+'/admin/presentation');
  const pages=owner.locator('[data-items=pages] > [data-id]');
  assert.ok(await pages.count() > 0);
  await owner.locator('[data-tab=menu]').click();
  assert.ok(await owner.locator('[data-panel=menu]').isVisible());
  await owner.goto(site+list);
  await owner.locator('#invite summary').click();
  await owner.locator('[name=login]').fill('fixture_staff');
  await owner.locator('#invite [name=mode]').selectOption('password');
  const help=owner.locator('#invite .staff-help-trigger').first();
  await help.hover();
  await owner.locator('#staff-help-panel:popover-open').waitFor();
  await help.click();
  assert.equal(await help.getAttribute('aria-expanded'),'true');
  await owner.keyboard.press('Escape');
  await owner.locator('#staff-help-panel:popover-open').waitFor({state:'hidden'});
  sql("update admin_sessions set password_at=now()-interval '11 minutes'");
  await owner.locator('#invite [value=copy]').click();
  await owner.locator('#staff-confirm-password input').fill(ownerPass);
  await owner.locator('#staff-confirm-password [value=ok]').click();
  const link = await owner.locator('[data-access-secret]').inputValue();
  const staff = await actor();
  await staff.goto(link);
  assert.equal(sql('select count(*) from admin_access_grants'), '1');
  const firstPass = password();
  await staff.locator('[name=password]').fill(firstPass);
  await staff.locator('[name=confirm]').fill(firstPass);
  await staff.locator('[data-accept-access] button.primary-button').click();
  await staff.waitForURL(site+'/admin');
  const form = {token:new URL(link).hash.slice(1),password:firstPass,confirm:firstPass};
  assert.equal((await post(staff,'/admin/access',form)).status(),410);
  assert.equal((await staff.request.get(site+list)).status(),403);
  const ownerId = sql("select id from users where username='alfa_it'");
  assert.equal((await post(owner,list+'/'+ownerId,{action:'fee',percent:'0'})).status(),403);
  console.log('PASS fresh inline confirmation, single-use invitation and owner-only management');
  const id = sql("select id from users where username='fixture_staff'");
  const change = data => post(owner,list+'/'+id,data);
  assert.equal((await staff.request.get(site+'/seller/modules')).status(),200);
  const ownCabinet=await (await staff.request.get(site+'/seller/modules')).text();
  assert.ok(!ownCabinet.includes('tbank-opencart'));
  assert.equal((await post(staff,list+'/'+id,{action:'fee',percent:'0'})).status(),403);
  for (const [percent,expected] of [['7,25',725],['0',0],['',null]]) {
    assert.equal((await change({action:'fee',percent})).status(),303);
    assert.equal(sql("select coalesce(staff_fee_bps::text,'none') from users where id='"+id+"'"),String(expected??'none'));
    if(expected!==null) {
      const finance=await (await staff.request.get(site+'/seller/finance')).json();
      assert.equal(finance.commission_bps,expected);
      assert.equal(finance.sublicense_extra_bps,0);
    }
  }
  assert.equal((await change({action:'fee',percent:'50.01'})).status(),400);
  console.log('PASS staff author cabinet, owner-only fees, zero fee and tariff reset');
  const result = await change({action:'issue',delivery:'mail',email:'staff@example.org'});
  assert.match(await result.text(),/Письмо передано/);
  const mail = 'http://'+docker(['port',smtp,'8025/tcp']);
  const messages = await (await fetch(mail+'/api/v1/messages')).json();
  const message = await (await fetch(mail+'/api/v1/message/'+messages.messages[0].ID)).json();
  const token = message.Text.match(/\/admin\/access#([\w-]{43})/)[1];
  const next = password(), recover = {token,password:next,confirm:next};
  const recipient = await actor();
  const attempts = await Promise.all([post(recipient,'/admin/access',recover),post(recipient,'/admin/access',recover)]);
  assert.deepEqual(attempts.map(r=>r.status()).sort(),[303,410]);
  assert.equal((await staff.request.get(site+'/admin',{maxRedirects:0})).status(),303);
  console.log('PASS SMTP recovery and concurrent single use');
  const expiredGrant = await change({action:'issue',delivery:'copy'});
  const extract = async response => (await response.text()).match(/data-access-secret[^>]+value="([^"]+)"/)[1];
  const expiredToken = new URL(await extract(expiredGrant)).hash.slice(1);
  sql("update admin_access_grants set expires_at=now()-interval '1 second'");
  assert.equal((await post(staff,'/admin/access',{...recover,token:expiredToken})).status(),410);
  const grant = await change({action:'issue',delivery:'copy'});
  const revokedToken = new URL(await extract(grant)).hash.slice(1);
  assert.equal((await change({action:'revoke'})).status(),303);
  assert.equal((await post(staff,'/admin/access',{...recover,token:revokedToken})).status(),410);
  const mode = await change({action:'mode',mode:'key'});
  const setup = await extract(mode);
  const login = await post(staff,'/admin/login',{login:'fixture_staff',password:next});
  assert.equal(login.headers().location,'/admin/passkey');
  await staff.goto(site+'/admin/passkey');
  await enroll(staff,setup);
  const recovery = await change({action:'issue',delivery:'copy'});
  await recipient.goto(await extract(recovery));
  const recoveredPass = password();
  await recipient.locator('[name=password]').fill(recoveredPass);
  await recipient.locator('[name=confirm]').fill(recoveredPass);
  await recipient.locator('[data-accept-access] button.primary-button').click();
  await recipient.waitForURL(site+'/admin/passkey');
  assert.equal((await staff.request.get(site+'/admin',{maxRedirects:0})).status(),200);
  await enroll(recipient);
  assert.equal((await staff.request.get(site+'/admin',{maxRedirects:0})).status(),303);
  assert.equal(sql("select count(*) from user_passkeys where user_id='"+id+"'"),'1');
  console.log('PASS expiry, revocation, key requirement and completed recovery revokes old sessions');
  sql("insert into users(username,display_name,email,ref_code) values('customer_fixture','Buyer','buyer@example.org','test-customer')");
  for (const fields of [{login:'Customer_Fixture'}, {login:'new_staff',email:'BUYER@example.org'}]) {
    const collision = await post(owner,list,{mode:'key',delivery:'copy',...fields});
    assert.equal(collision.status(),400);
  }
  const keyInvite = await post(owner,list,{login:'key_staff',mode:'key',delivery:'copy'});
  const newStaff = await actor();
  await newStaff.goto(await extract(keyInvite));
  const keyPassword = password();
  await newStaff.locator('[name=password]').fill(keyPassword);
  await newStaff.locator('[name=confirm]').fill(keyPassword);
  await newStaff.locator('[data-accept-access] button.primary-button').click();
  await newStaff.waitForURL(site+'/admin/passkey');
  assert.equal(sql("select password_hash is null from users where username='key_staff'"),'t');
  await enroll(newStaff);
  assert.equal(sql("select admin_password_only from users where username='key_staff'"),'f');
  console.log('PASS key-based invitation and existing customer protection');
  docker(['stop',smtp]);
  const failure = await change({action:'issue',delivery:'mail',email:'staff@example.org'});
  assert.match(await failure.text(),/Отправить письмо не удалось/);
  assert.equal(sql('select count(*) from admin_access_grants'),'0');
  assert.equal(sql("select count(*) from admin_access_events where action='mail_failed'"),'1');
  console.log('PASS mail failure invalidation and audit');
  }
  await browser.close(); browser = undefined;
  }
} catch(error) {
  if(process.env.PAYOUT_FIXTURE==='1'){
    // Only error headlines from the disposable database, never SQL parameters.
    const result=await import('node:child_process').then(({spawnSync})=>spawnSync('docker',['logs',db],{encoding:'utf8'}));
    console.error((result.stderr||'').split('\n').filter(line=>line.includes('ERROR:')).slice(-6).join('\n'));
  }
  throw error;
} finally {
  if (browser) await browser.close();
  for (const n of [app,smtp,db]) { try { docker(['rm','-fv',n]); } catch {} }
  try { docker(['network','rm',name]); } catch {}
}
