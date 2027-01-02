// Disposable schema only. No usable external credentials. Delay all queue jobs.
import assert from 'node:assert/strict';
import {createHash,randomBytes} from 'node:crypto';
import {execFileSync} from 'node:child_process';
import {readFileSync} from 'node:fs';

export async function checkBlog({ owner, site, sql, post, actor, app, docker, output }) {
  owner.setDefaultTimeout(7500);
  const errors = [];
  owner.on('pageerror', e => errors.push(e.message));
  await owner.route('**/*', r => new URL(r.request().url()).origin === site ? r.continue() : r.abort());
  const shot = async name => {
    await owner.evaluate(() => document.fonts.ready);
    assert.equal(await owner.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true, name);
    if (output !== '1') await owner.screenshot({path:output+'/'+name+'.png'});
  };
  // Warm the same channel cache the background scheduler or the RSS feed may use.
  await owner.request.get(site+'/news/dzen.xml');
  sql("UPDATE editorial_mailbox SET settings=jsonb_set(settings,'{distribution}','{\"adapt\":false,\"report\":false}');");
  sql("INSERT INTO autopublish_channels(provider,label,target_ref,token_ciphertext,template_body,include_link_button) VALUES ('telegram','Блог','-1001234567890',decode('00','hex'),'<b>{{title}}</b> {{excerpt}}',true),('max','Новости','-1234567',decode('00','hex'),'{{title}} {{excerpt}} {{url}}',false); INSERT INTO autopublish_route_graph(source_kind,channel_id,delay_minutes) SELECT 'blog',id,1440 FROM autopublish_channels WHERE provider IN ('telegram','max') ON CONFLICT(source_kind,category_slug,channel_id) DO UPDATE SET delay_minutes=1440;");
  // Save through the normal route so the existing channel snapshot is invalidated.
  assert.equal((await post(owner,'/admin/autopublish/settings',{
    enabled:'1',quiet_start_hour:'23',quiet_end_hour:'8',min_interval_minutes:'10',
    default_utm_campaign:'autopublish',dzen_feed_enabled:'1',dzen_feed_title:'Новости',
    dzen_feed_description:'Анонсы статей'
  })).status(),303);
  const cover='/static/editorial/parcel.avif';
  const topic='Доставка в OpenCart и настройка вариантов получения заказа для разных городов';
  const more='## Как это работает\n\nСравните **12 вариантов** и условия доставки.\n\n'+'Условия зависят от города и времени оформления заказа. '.repeat(7);
  const form={slug:'blog-example-post',title:topic,cover,source_lang:'ru',excerpt:'Сравните 12 вариантов доставки & их стоимость.',content:more,dzen:'off'};
  assert.equal((await post(owner,'/admin/blog',form)).status(),303);
  const key=sql("SELECT id FROM blog_posts WHERE slug='blog-example-post'");
  const go='/admin/blog?post='+key;
  const foreign=await owner.request.post(site+'/admin/blog/preview',{headers:{Origin:'https://invalid.example'},data:{channels:true,ai:true}});
  assert.equal(foreign.status(),403);
  const guest=await actor();
  assert.equal((await guest.request.get(site+go,{maxRedirects:0})).status(),303);
  await guest.goto(site+'/blog/blog-example-post');
  assert.equal(await guest.locator('a[href*="/admin/blog?post="]').count(),0);
  await guest.close();
  const endpoint='/admin/blog/posts/'+key;
  // An unavailable provider must leave an explicit, selectable fallback and no jobs.
  sql("UPDATE editorial_mailbox SET settings=jsonb_set(settings,'{distribution,adapt}','true')");
  const fallback=await owner.request.post(site+'/admin/blog/preview',{
    headers:{Origin:site}, data:{...form,text:more,channels:true,ai:true}
  });
  assert.equal(fallback.status(),200);
  const check=(await fallback.json()).distribution;
  assert.ok(check.ai && check.ticket && check.valid);
  assert.deepEqual(check.samples.filter(s=>s.on).map(s=>s.source),Array(2).fill('Резервный текст из анонса'));
  assert.equal(sql('SELECT count(*) FROM autopublish_outbox'),'0');
  sql("UPDATE editorial_mailbox SET settings=jsonb_set(settings,'{distribution,adapt}','false')");
  for(const width of [1440,390,320]) {
    await owner.setViewportSize({width,height:width===1440?980:844});
    await owner.goto(site+'/admin/blog');
    await shot('blog-list-'+width);
    await owner.locator('.blog-filter [name=q]').fill('оформления заказа');
    await owner.locator('.blog-filter button').click();
    await owner.locator('.blog-edit[href="'+go+'"]').waitFor();
    await owner.locator('.blog-edit[href="'+go+'"]').focus();
    await owner.keyboard.press('Enter');
    await owner.waitForURL(site+go);
    assert.equal(await owner.locator('#cover').inputValue(),cover);
    assert.equal(await owner.locator('input[name=announce]').isChecked(),false);
    await owner.locator('.ProseMirror h2').first().waitFor();
    await shot('blog-editor-'+width);
    assert.ok(await owner.locator('#post-title').evaluate(t => t.scrollHeight<=t.clientHeight+1));
    await owner.locator('#channel-preview').click();
    await owner.locator('#sample-grid .sample-post').first().waitFor();
    await shot('blog-preview-'+width);
    assert.equal(await owner.locator('#sample-grid .sample-post').count(),2);
    assert.equal(await owner.locator('#sample-grid mark').innerText(),'12');
    assert.equal(await owner.locator('#sample-grid .sample-action').count(),1);
    assert.equal(await owner.locator('#sample-grid .sample-link').count(),1);
    await owner.keyboard.press('Escape');
    assert.equal(await owner.locator('#channel-view').isVisible(),false);
  }
  await owner.locator('#channel-preview').click();
  await owner.locator('#sample-apply').click();
  assert.ok(await owner.locator('#channel-ticket').inputValue());
  await owner.locator('#post-excerpt').fill('Новый анонс без разметки');
  assert.equal(await owner.locator('#channel-ticket').inputValue(),'');
  await owner.locator('#post-excerpt').fill(form.excerpt);
  await owner.locator('[name=announce]').check();
  const response=owner.waitForResponse(r=>r.url().endsWith('/admin/blog/preview'));
  await owner.locator('#channel-preview').click();
  await owner.locator('#sample-apply').waitFor();
  await owner.locator('#sample-apply').click();
  const approved=(await (await response).json()).distribution.samples.filter(s=>s.on);
  assert.equal(approved.length,2);
  const fields=await owner.locator('form[data-writing-editor]').evaluate(f=>Object.fromEntries(new FormData(f)));
  assert.equal((await post(owner,endpoint,{...fields,title:'Изменено'})).status(),400);
  assert.equal((await post(owner,endpoint,{...fields,sample:fields.sample.slice(8)})).status(),400);
  sql("UPDATE editorial_mailbox SET settings=jsonb_set(settings,'{distribution,blog_tg}','false')");
  assert.equal((await post(owner,endpoint,fields)).status(),400);
  sql("UPDATE editorial_mailbox SET settings=jsonb_set(settings,'{distribution,blog_tg}','true')");
  assert.equal(sql('SELECT count(*) FROM autopublish_outbox'),'0');
  const sent=owner.waitForResponse(r=>r.request().method()==='POST'&&r.url().endsWith(endpoint));
  await owner.locator('.desk-actions .primary-button').click();
  assert.ok([200,303].includes((await sent).status()));
  await owner.waitForURL(site+'/blog/blog-example-post');
  assert.equal(await owner.locator('a[href="'+go+'"]').count(),1);
  assert.equal((await post(owner,endpoint,fields)).status(),409);
  assert.equal(sql("SELECT count(*) FROM autopublish_outbox WHERE status='queued' AND attempts=0 AND rendered_text LIKE '%<b>%'"),'2');
  assert.equal(sql("SELECT count(*) FROM autopublish_outbox WHERE rendered_text LIKE '%<mark>12</mark>%'"),'1');
  for(const sample of approved){
    const value=sql("SELECT rendered_text FROM autopublish_outbox o JOIN autopublish_channels c ON c.id=o.channel_id WHERE c.provider='"+sample.provider+"'");
    assert.equal(value,sample.text);
  }
  assert.equal(sql("SELECT adapt FROM editorial_dispatch WHERE source_id='"+key+"'"),'off');
  await owner.goto(site+'/admin/blog?since=1990-01-01&until=1990-01-01');
  assert.equal(await owner.locator('.blog-edit').count(),0);
  assert.equal((await owner.request.get(site+'/admin/blog?since=2026-02-31')).status(),400);
  sql("WITH a AS (INSERT INTO blog_posts(slug,author_id,source_lang,published_at,is_published) SELECT 'page-check-'||n,author_id,'ru',now()-interval '1 day'*n,true FROM blog_posts CROSS JOIN generate_series(1,24) n WHERE slug='blog-example-post' RETURNING id,slug) INSERT INTO blog_post_translations(post_id,lang,title,excerpt,content_html) SELECT id,'ru',slug,'abc','<p>date</p>' FROM a");
  await owner.goto(site+'/admin/blog?q=page-check&order=old');
  assert.equal(await owner.locator('.blog-edit').count(),20);
  assert.match(await owner.locator('.blog-edit').first().innerText(),/page-check-24/);
  await owner.locator('#published [rel=next]').click();
  await owner.locator('#published [rel=prev]').waitFor();
  assert.equal(await owner.locator('.blog-edit').count(),4);
  await owner.goto(site+'/admin/newsroom/mail#distribution');
  await owner.locator('#announcement-style summary').click();
  await owner.locator('[name=tg_points]').selectOption('1');
  await owner.locator('[name=sample_minutes]').fill('30');
  await shot('blog-settings-320');
  const settings=await owner.locator('#mail-settings').evaluate(f=>Object.fromEntries(new FormData(f)));
  const save={...settings,action:'save'};
  const path=await owner.locator('#mail-settings').getAttribute('action')||'/admin/newsroom/mail';
  assert.equal((await post(owner,path,{...save,tg_points:'5'})).status(),400);
  assert.equal((await post(owner,path,save)).status(),303);
  await owner.reload();
  assert.equal(await owner.locator('[name=tg_points]').inputValue(),'1');
  assert.equal(await owner.locator('[name=max_points]').inputValue(),'2');
  assert.equal(await owner.locator('[name=sample_minutes]').inputValue(),'30');
  await checkRelatedModules({owner,site,sql,output});
  await checkPurchase({owner,site,sql,post,app,docker,output});
  assert.deepEqual(errors,[]);
  console.log('PASS articles, search, access, preview, ticket, delivery queue, revision and settings');
}

// Last step, on the disposable database only. Do not warm these article keys before seeding.
async function checkRelatedModules({owner, site, sql, output}) {
  sql(`
    UPDATE modules SET status='published' WHERE slug IN ('strizh','easychat-opencart','sapsan');
    UPDATE modules SET gallery_media='[{"type":"card_cover","url":"/static/products/tbank-cover.avif"}]',cover_url=null
      WHERE slug='tbank-acquiring';
    UPDATE modules SET cover_url='https://invalid.example/untrusted.avif',title=repeat('long',25) || '<i>demo</i>'
      WHERE slug='sapsan';
    WITH n AS (
      INSERT INTO site_news(author_id,slug,title,excerpt,content_md,content_html,published_at,publish_tg,publish_max,publish_dzen_rss)
      SELECT author_id,'release-fixture','Обновление платёжного модуля','Совместимость с новыми сборками OpenCart',
        'Проверили настройки приёма платежей','<p>Проверили настройки приёма платежей</p>',now(),false,false,false
        FROM blog_posts WHERE slug='opencart-cache-checklist' RETURNING id)
    INSERT INTO press_events(module_id,kind,version,handled,news_id)
        SELECT m.id,'module_release','test-2',true,n.id FROM modules m CROSS JOIN n WHERE m.slug='tbank-acquiring';
    INSERT INTO blog_post_modules(post_id,module_id,sort_order)
    SELECT p.id,m.id,x.ord FROM blog_posts p
    CROSS JOIN unnest(ARRAY['strizh','tbank-acquiring','sapsan','easychat-opencart','shelf-manager','lastochka-notify-free'])
      WITH ORDINALITY AS x(slug,ord)
    JOIN modules m ON m.slug=x.slug WHERE p.slug='opencart-cache-checklist';
  `);
  const reader = await owner.context().browser().newPage({javaScriptEnabled:false, locale:'ru-RU'});
  reader.setDefaultTimeout(7500);
  try {
    await reader.route('**/*', r => new URL(r.request().url()).origin === site ? r.continue() : r.abort());
    const address=site+'/blog/opencart-cache-checklist';
    assert.equal((await reader.goto(address)).status(), 200);
    const list=reader.getByRole('region',{name:'Связанные модули'});
    const links=list.getByRole('link');
    assert.deepEqual(await links.evaluateAll(xs=>xs.map(a=>a.pathname)),
      ['/module/strizh','/module/tbank-acquiring','/module/sapsan','/module/easychat-opencart']);
    assert.equal(await list.locator('img').count(),3);
    assert.equal(await links.nth(2).locator('i,img').count(),0);
    assert.match(await links.nth(2).innerText(), /<i>demo<\/i>/);
    assert.match(await links.last().innerText(), /Бесплатно/);
    assert.match(await links.nth(1).locator('img').getAttribute('src'),/tbank-cover/);
    for(const width of [1440,640,390,320]) {
      await reader.setViewportSize({width,height:1600});
      await list.evaluate(e=>e.scrollIntoView({block:'center'}));
      await list.evaluate(async e=>{
        await document.fonts.ready;
        await Promise.all([...e.querySelectorAll('img')].map(img=>img.decode()));
      });
      assert.ok(await list.evaluate(e=>[...e.querySelectorAll('img')].every(i=>
        i.naturalWidth && i.src.endsWith('.avif') && i.loading==='lazy' && getComputedStyle(i).objectFit==='contain')));
      assert.ok(await links.evaluateAll(xs=>xs.every(a=>a.scrollWidth<=a.clientWidth+1 &&
        a.getBoundingClientRect().height>=44 && a.getBoundingClientRect().right<=innerWidth)));
      if(output!=='1') await list.screenshot({path:output+'/blog-modules-'+width+'.png'});
    }
    await links.first().focus();
    await reader.keyboard.press('Tab');
    assert.ok(await links.nth(1).evaluate(a=>document.activeElement===a && getComputedStyle(a).outlineStyle!=='none'));
    await reader.keyboard.press('Enter');
    await reader.waitForURL(site+'/module/tbank-acquiring');
    assert.equal((await reader.goto(site+'/news/release-fixture')).status(),200);
    assert.deepEqual(await links.evaluateAll(xs=>xs.map(a=>a.pathname)),['/module/tbank-acquiring']);
    assert.match(await list.locator('img').getAttribute('src'),/tbank-cover/);
    for(const width of [1440,390,320]) {
      await reader.setViewportSize({width,height:900});
      assert.ok(await list.evaluate(e=>e.scrollWidth<=e.clientWidth+1 && e.getBoundingClientRect().right<=innerWidth));
      if(output!=='1') await list.screenshot({path:output+'/news-modules-'+width+'.png'});
    }
    sql("UPDATE modules SET short_summary='Уведомления о заказах в Telegram и VK без лишнего шума' WHERE slug='easychat-opencart'");
    await reader.goto(site+'/blog/opencart-order-notifications');
    assert.equal(await reader.locator('#blog-related-modules').innerText(),'Рекомендуемые модули');
    assert.equal(await reader.locator('.article-pick').first().getAttribute('href'),'/module/easychat-opencart');
    // A single relevant headline term wins even when the entire title cannot match.
    sql("UPDATE modules SET short_summary='Подготовка AVIF' WHERE slug='sapsan'");
    await reader.goto(site+'/blog/opencart-4-php83-checklist');
    assert.equal(await reader.locator('.article-pick').first().getAttribute('href'),'/module/sapsan');
    // Just one published translation per locale. Never expose the other Russian cards.
    const langs = 'en de es fr uk kk be uz az hy ka ro sr'.split(' ');
    const art = '11111111-2222-4333-a444-555555555555';
    sql(`
      CREATE TEMP TABLE test_lang AS SELECT unnest(string_to_array('${langs.join(' ')}',' ')) AS code;
      INSERT INTO blog_post_translations(post_id,lang,title,excerpt,content_html)
        SELECT p.id,code,'Post '||code,'Intro','<p>Text</p>' FROM blog_posts p CROSS JOIN test_lang
        WHERE p.slug='opencart-cache-checklist';
      INSERT INTO public_locale_texts(on_docs,path,lang,revision,title,summary,body_html)
        SELECT false,path,code,md5(content::text),'Login '||code,'Login','<p>Text</p>'
        FROM public_locale_page_sources CROSS JOIN test_lang WHERE NOT on_docs AND path='/module/strizh';
      INSERT INTO media_images(id,width,height,frame_count,size_bytes,min_quality,catalog_preview_480)
        VALUES ('${art}',1280,720,1,10000,80,true);
      INSERT INTO cover_recipes(module_id,layout) SELECT id,'{}' FROM modules WHERE slug='strizh';
      INSERT INTO cover_versions(module_id,lang,shape,fingerprint,image)
        SELECT id,'sr','wide','fixture','${art}' FROM modules WHERE slug='strizh';
    `);
    for(const lang of langs) {
      const response=await reader.request.get(site+'/'+lang+'/blog/opencart-cache-checklist');
      assert.equal(response.status(),200,lang);
      const picks=(await response.text()).split('id="blog-related-modules"')[1]?.split('</section>')[0] || '';
      assert.equal(picks.match(/class="article-pick /g)?.length,1,lang);
      assert.ok(picks.includes('href="/'+lang+'/module/strizh"') && picks.includes('Login '+lang),lang);
      assert.equal(picks.includes(art+'-card-480.avif'),lang==='sr',lang);
    }
    console.log('PASS related modules, covers, no JS, mobile, keyboard, fallback, filtering and 14 locales');
  } finally { await reader.close(); }
}

// These records, archives and watermark keys only exist in the disposable fixture.
async function checkPurchase({owner,site,sql,post,app,docker,output}) {
  const zip=execFileSync('python3',['-c',`
import io,sys,zipfile
installer=io.BytesIO()
with zipfile.ZipFile(installer,'w',zipfile.ZIP_DEFLATED) as z:
 for i in range(6): z.writestr('upload/catalog/file%d.php'%i,'<?php // fixture')
with zipfile.ZipFile(sys.stdout.buffer,'w',zipfile.ZIP_DEFLATED) as z:
 for v in ['OC23','OC3','OC4']: z.writestr(f'packages/{v}/sample.ocmod.zip',installer.getvalue())
`]);
  const sha=b=>createHash('sha256').update(b).digest('hex');
  const user=randomBytes(32);
  const mid=sql("UPDATE modules SET is_free=false,price_kopecks=100000,watermark_enabled=true,seller_id=(SELECT id FROM users WHERE username='alfa_it') WHERE slug='tbank-acquiring' RETURNING id");
  const path='/admin/modules/'+mid+'/access';
  const tariff={code:'newbuilds',title:'Новые версии',billing_model:'updates_support',
    interval_unit:'quarterly',price_rub:'350',support_rub:'0',enabled:'1'};
  const plans='/admin/modules/'+mid+'/subscriptions';
  assert.equal((await post(owner,plans,{...tariff,support_rub:'350'})).status(),400);
  assert.equal((await post(owner,plans,tariff)).status(),303);
  const plan=sql(`SELECT id FROM module_subscription_plans WHERE module_id='${mid}' AND code='newbuilds'`);
  const save=(n,m)=>post(owner,path,{update_months:String(n),support_months:String(m)});
  assert.equal((await save(121,3)).status(),400);
  assert.equal((await save(3,6)).status(),303);
  const settings=await owner.goto(site+'/admin/modules/'+mid+'/integrations?saved=terms#access');
  assert.equal(settings.status(),200);
  assert.equal(await owner.locator('[name=update_months]').inputValue(),'3');
  if(output!=='1') await owner.locator('#access + section').screenshot({path:output+'/seller-terms.png'});
  sql(`INSERT INTO users(username,display_name,ref_code) VALUES('buyer_fixture','Покупатель','access-fixture');
    INSERT INTO customer_sessions SELECT decode('${sha(user)}','hex'),id,now()+interval '1 hour',now()+interval '1 hour'
      FROM users WHERE username='buyer_fixture';`);
  const buyer=sql("SELECT id FROM users WHERE username='buyer_fixture'");
  const order=sql(`INSERT INTO orders(buyer_id,provider,status,total_kopecks,paid_at)
    VALUES('${buyer}','cloudpayments','paid',100000,now()) RETURNING id`);
  sql(`INSERT INTO cloudpayments_orders(order_id,is_test,email) VALUES('${order}',false,'access@example.invalid');
    INSERT INTO order_items(order_id,module_id,seller_id,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks)
    SELECT '${order}',id,seller_id,100000,100000,15000,85000 FROM modules WHERE id='${mid}';`);
  const ledger=`purchase_access('${mid}','${buyer}')`;
  assert.equal((await save(0,0)).status(),303);
  assert.equal(sql(`SELECT included_updates,included_support,updates_until>now() FROM ${ledger}`),'3|6|t');
  const ids=[];
  for(const n of [1,2]){
    const file='fixture-'+n+'.zip';
    docker(['exec','-i',app,'sh','-c','cat >/app/releases/'+file],zip);
    ids.push(sql(`INSERT INTO module_releases(module_id,version,storage_key,file_size_bytes,sha256_hex,changelog_md)
      VALUES('${mid}','99.0.${n}','${file}',${zip.length},'${sha(zip)}','**Вход в один клик**') RETURNING id`));
  }
  // Move ONLY the test clock in the isolated database to check expiry and the cutoff.
  sql(`BEGIN; ALTER TABLE module_releases DISABLE TRIGGER date_approved_release;
    UPDATE module_releases SET available_since=now()-interval '2 months' WHERE id='${ids[0]}';
    ALTER TABLE module_releases ENABLE TRIGGER date_approved_release;
    UPDATE orders SET paid_at=now()-interval '4 months' WHERE id='${order}'; COMMIT;`);
  const key=randomBytes(16).toString('hex').toUpperCase();
  sql(`INSERT INTO license_grants(order_item_id,order_id,module_id,seller_id,buyer_id,license_key_hash,license_key_cipher,license_key_masked)
       SELECT id,order_id,module_id,seller_id,'${buyer}','${sha(key)}',decode('01','hex'),'fixture' FROM order_items WHERE order_id='${order}';
       UPDATE modules SET current_version='99.0.2' WHERE id='${mid}';
       UPDATE subscription_policy SET mode='autopay' WHERE id=1;`);
  const page=await owner.context().browser().newPage({javaScriptEnabled:false,locale:'ru-RU'});
  try {
    page.setDefaultTimeout(7500);
    await page.route('**/*', r=>new URL(r.request().url()).origin===site ? r.continue() : r.abort());
    const address=site+'/module/tbank-acquiring';
    const url=(i,code='OC3')=>address+'/download/'+ids[i]+'?package='+code;
    assert.equal((await page.request.get(url(0))).status(),404);
    await page.context().addCookies([{url:site,name:'miropencart-customer',value:user.toString('base64url')}]);
    const api=async()=>{
      const check=await page.request.post(site+'/api/v1/license/check-update',{data:{
        module_slug:'tbank-acquiring', current_version:'99.0.1', license_key:key}});
      assert.equal(check.status(),200);
      const data=await check.json();
      assert.equal(data.update_available,true);
      assert.match(data.changelog_summary,/Вход/);
      return data.updates_entitled;
    };
    assert.equal(await api(),false);
    const renewalPage=site+'/subscriptions/checkout/'+plan;
    const html=await page.request.get(renewalPage);
    assert.equal(html.status(),200);
    assert.doesNotMatch(await html.text(),/name="license_id"/);
    const item=sql(`SELECT id FROM order_items WHERE order_id='${order}'`);
    const ticket={subject:'Установка',message:'Как установить модуль?',category:'install',order_id:order+'/'+item};
    assert.equal((await post(page,'/account/tickets',{...ticket,order_id:order+'/'+mid})).status(),400);
    assert.equal((await post(page,'/account/tickets',{...ticket,store_id:mid})).status(),404);
    for(let i=0;i<2;++i){
      const created=await post(page,'/account/tickets',ticket);
      assert.equal(created.status(),303);
      const thread=await page.request.get(site+created.headers().location);
      assert.equal(thread.status(),200);
      assert.match(await thread.text(),/Поддержка до/);
    }
    const resp=await page.goto(address);
    assert.equal(await page.locator('a[href="#plans"]').count(),1);
    assert.equal(resp.status(),200);
    assert.match(resp.headers()['cache-control'],/no-store/);
    const files=page.locator('#downloads');
    assert.equal(await files.locator('[href*="?package="]').count(),3);
    assert.match(await page.locator('.purchase-window').textContent(),/Вход в один клик/);
    assert.equal((await page.request.head(url(1))).status(),404);
    assert.equal((await page.request.get(url(0,'xxx'))).status(),404);
    for(const width of [1440,390,320]) {
      await page.setViewportSize({width,height:1100});
      await page.locator('.purchase-window details').evaluate(e=>e.open=true);
      await page.evaluate(()=>document.fonts.ready);
      assert.ok(await files.evaluate(e=>e.scrollWidth<=e.clientWidth+1&&e.getBoundingClientRect().right<=innerWidth));
      if(output!=='1') await page.locator('aside .ym-hide-content').first().screenshot({path:output+'/buyer-access-'+width+'.png'});
    }
    const langs='en de es fr uk kk be uz az hy ka ro sr'.split(' ');
    sql(`INSERT INTO public_locale_texts(on_docs,path,lang,revision,title,summary,body_html)
      SELECT false,path,code,md5(content::text),'Payment '||code,'Integration','<p>Text</p>'
      FROM public_locale_page_sources CROSS JOIN unnest(string_to_array('${langs.join(' ')}',' ')) AS t(code)
      WHERE NOT on_docs AND path IN ('/module/tbank-acquiring','/news/release-fixture');`);
    const labels=JSON.parse(readFileSync('crates/templates/locales/ui.json','utf8'));
    for(const lang of langs){
      const path=site+'/'+lang;
      if(lang==='es'||lang==='en'){
        const news=await page.request.get(path+'/news/release-fixture');
        if(await page.request.get(site+'/news/release-fixture').then(r=>r.status()===200)) {
          assert.equal(news.status(),200);
          assert.match(await news.text(),new RegExp('href="/'+lang+'/module/tbank-acquiring"'));
        }
      }
      const translated=await page.request.get(path+'/module/tbank-acquiring');
      assert.equal(translated.status(),200,lang);
      const panel=(await translated.text()).split('class="purchase-window"')[1]?.split('class="purchase-extra"')[0];
      assert.ok(panel?.includes('?package=OC4') && !panel.includes('Вход в один клик'),lang);
      for(const key of ['Ваша покупка','Полный комплект','Обновления']) assert.ok(panel.includes(labels[lang][key]),lang+' '+key);
      if(lang==='en'||lang==='es') {
        await page.goto(path+'/module/tbank-acquiring');
        assert.equal(await files.locator('a').count(),4);
        assert.ok(await files.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
        if(output!=='1') await files.screenshot({path:output+'/access-'+lang+'.png'});
      }
    }
    const head=await page.request.head(url(0));
    assert.equal(head.status(),200);
    assert.equal(sql(`SELECT downloads_count FROM order_items WHERE order_id='${order}'`),'0');
    const res=await page.request.get(url(0));
    assert.equal(res.status(),200);
    const marked=await res.body();
    assert.equal(Number(head.headers()['content-length']),marked.length);
    assert.match(res.headers()['content-disposition'],/sample.ocmod.zip/);
    assert.equal(sql(`SELECT channels_mask,package_code FROM archive_watermark_issues WHERE order_id='${order}' AND watermarked_sha256='${sha(marked)}'`),'15|OC3');
    execFileSync('python3',['-c',`import io,zipfile,sys
z=zipfile.ZipFile(io.BytesIO(sys.stdin.buffer.read()))
assert z.testzip() is None
for i in range(6): assert z.read(f'upload/catalog/file{i}.php')==b'<?php // fixture'`],{input:marked});
    const addInvoice=(support)=>sql(`WITH p AS (
       INSERT INTO module_subscription_plans(module_id,seller_id,code,title,billing_model,interval_unit,price_kopecks,support_kopecks,support_schedule,service_code,service_scope)
       SELECT id,seller_id,${support?"'advice:1','Консультация','support','monthly',10000,10000,'monthly','advice','Поддержка при установке'":"'up','Обновления','updates_support','monthly',10000,0,NULL,NULL,NULL"}
       FROM modules WHERE id='${mid}' RETURNING *)
       ,s AS (INSERT INTO module_subscriptions(plan_id,module_id,seller_id,buyer_id,initial_order_id,price_kopecks,current_period_end)
       SELECT id,module_id,seller_id,'${buyer}','${order}',10000,now()+interval '1 month' FROM p RETURNING id)
       INSERT INTO subscription_invoices(subscription_id,cycle_number,amount_kopecks,status,paid_at,period_start,period_end)
       SELECT id,1,10000,'paid',now(),now(),now()+interval '1 month' FROM s RETURNING id`);
    addInvoice(true);
    assert.equal((await page.request.get(url(1))).status(),404);
    assert.equal(await api(),false);
    const renewal=addInvoice(false);
    assert.equal(await api(),true);
    assert.equal((await page.request.get(url(1))).status(),200);
    // Earned versions stay with the buyer after expiration of a paid interval.
    sql(`UPDATE subscription_invoices SET period_start=now()-interval '2 months',period_end=now()-interval '1 month' WHERE id='${renewal}'`);
    assert.equal(await api(),false);
    sql(`UPDATE subscription_invoices SET period_start=now(),period_end=now()+interval '1 month',is_test=true WHERE id='${renewal}'`);
    assert.equal(await api(),false);
    sql(`UPDATE subscription_invoices SET is_test=false,status='refunded' WHERE id='${renewal}'`);
    assert.equal((await page.request.get(url(1))).status(),404);
    sql(`UPDATE orders SET status='refunded' WHERE id='${order}'`);
    assert.equal((await page.request.get(url(0))).status(),404);
    console.log('PASS terms, expiration, scopes, 4 marks, HEAD, contents, refund, UI');
  } finally {await page.close();}
}
