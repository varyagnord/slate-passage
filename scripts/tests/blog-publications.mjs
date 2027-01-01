// Disposable schema only. No usable external credentials. Delay all queue jobs.
import assert from 'node:assert/strict';

export async function checkBlog({ owner, site, sql, post, actor, output }) {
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
