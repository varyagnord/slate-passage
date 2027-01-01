import assert from 'node:assert/strict';

export async function checkAdminWorkspace({owner, site, post, sql, mail}) {
  await owner.goto(site+'/admin');
  const sidebar = owner.locator('.staff-sidebar');
  const groups = await sidebar.locator('.staff-nav-group').evaluateAll(nodes => nodes.map(n => n.dataset.navGroup));
  assert.deepEqual(groups, [
    'Главное', 'Финансы и выплаты', 'Авторы и каталог', 'Редакция и дистрибуция',
    'Общение и уведомления', 'Настройки системы',
  ]);
  assert.equal(await sidebar.locator('[data-nav-group="Редакция и дистрибуция"] a[href="/admin/blog"]').count(),1);
  assert.equal(await sidebar.locator('[aria-current=page]').getAttribute('href'),'/admin');
  assert.equal(await owner.locator('#header-module-search').count(),0);
  assert.match((await owner.request.get(site+'/admin')).headers()['cache-control'],/no-store/);
  await owner.keyboard.press('Control+k');
  await owner.locator('#staff-search').fill('договоры');
  const link = owner.locator('#staff-quick a:visible');
  assert.equal(await link.count(),1);
  await owner.keyboard.press('Enter');
  await owner.waitForURL(site+'/admin/esignature/settings');
  await owner.getByRole('link',{name:'Журнал согласий'}).click();
  assert.equal(await sidebar.locator('[aria-current=page]').getAttribute('href'),'/admin/esignature/settings');
  await owner.locator('#consent-filter').fill('документ');
  await owner.getByRole('button',{name:'Найти',exact:true}).click();
  await owner.waitForURL(/consents\?q=/);
  assert.match(await owner.locator('#admin-consent-results').textContent(),/по этому запросу/);
  const noJs = await owner.context().browser().newContext({javaScriptEnabled:false,storageState:await owner.context().storageState()});
  try {
    const page=await noJs.newPage();
    await page.goto(site+'/admin/settings');
    await page.locator('form[action="/admin/settings/seller-mode"] button.primary-button').click();
    await page.waitForURL(site+'/admin/settings?saved=true');
    assert.match(await page.getByRole('status').textContent(),/Режим сохранён/);
  } finally { await noJs.close(); }
  await owner.goto(site+'/admin/settings');
  // Both saves must preserve the live region and its original DOM target.
  for (const mode of ['auto_approve','manual_approval']) {
    await owner.locator('#seller-mode').selectOption(mode);
    const saved=owner.waitForResponse(r=>r.url().endsWith('/admin/settings/seller-mode') && r.request().method()==='POST');
    await owner.locator('form[action="/admin/settings/seller-mode"] button.primary-button').click();
    assert.equal((await saved).status(),200);
    await owner.locator('#seller-mode-note[role=status]').filter({hasText:'Режим сохранён'}).waitFor();
    assert.equal(sql("SELECT value->>'seller_registration_mode' FROM site_settings WHERE key='marketplace'"),mode);
  }
  await owner.goto(site+'/admin/messages');
  await owner.getByRole('link',{name:'Непрочитанные',exact:true}).click();
  await owner.waitForURL(site+'/admin/messages?unread=true');
  // HTMX pushes history before the view transition swaps the DOM.
  await owner.locator('#admin-inbox-results').filter({hasText:'Непрочитанных'}).waitFor();
  assert.match(await owner.locator('#admin-inbox-results').textContent(),/Непрочитанных/);

  await owner.setViewportSize({width:375,height:812});
  assert.equal(await sidebar.isVisible(),false);
  await owner.getByRole('button',{name:'Разделы',exact:true}).click();
  await owner.locator('#staff-menu[open]').waitFor();
  await owner.keyboard.press('Escape');
  assert.equal(await owner.locator('#staff-menu[open]').count(),0);
  const overflow = await owner.evaluate(() => document.documentElement.scrollWidth > innerWidth
    ? [...document.querySelectorAll('body *')].filter(el=>el.getBoundingClientRect().right>innerWidth+1).slice(0,8).map(el=>el.tagName+' '+el.className)
    : []);
  assert.deepEqual(overflow,[]);
  // Help belongs to a field or a choice group. It must not change form data.
  for (const width of [390,1440]) {
    await owner.setViewportSize({width,height:844});
    await owner.goto(site+'/admin/brand');
    assert.equal(await owner.locator('.preset-choice .staff-help-trigger').count(),0);
    const group=owner.locator('fieldset:has(.preset-choice) legend .staff-help-trigger');
    assert.equal(await group.count(),1);
    const before=await owner.locator('.preset-choice input:checked').inputValue();
    await group.click();
    assert.equal(await owner.locator('.preset-choice input:checked').inputValue(),before);
    await owner.keyboard.press('Escape');
    await owner.goto(site+'/admin/blog?new=1');
    const help=owner.locator('.staff-help-label:has(label[for="post-excerpt"]) button');
    await owner.keyboard.press('Tab');
    await help.focus();
    await help.press('Enter');
    const panel=owner.locator('#staff-help-panel:popover-open');
    const rect=await panel.boundingBox({timeout:2000});
    assert.ok(rect && rect.x>=0 && rect.x+rect.width<=width && rect.y>=0 && rect.y+rect.height<=844);
    await owner.keyboard.press('Escape');
    assert.equal(await panel.count(),0);
    assert.equal(await owner.locator('label .staff-help-trigger').count(),0);
    const count=await owner.locator('.staff-help-trigger').count();
    await owner.evaluate(()=>document.dispatchEvent(new Event('htmx:after:settle')));
    assert.equal(await owner.locator('.staff-help-trigger').count(),count);
    await owner.locator('label[for="post-excerpt"]').click();
    assert.equal(await owner.evaluate(()=>document.activeElement.id),'post-excerpt');
  }
  console.log('PASS grouped admin help, keyboard, viewport, label binding and idempotent HTMX');
  await owner.setViewportSize({width:1280,height:800});

  const address='workspace-notices@example.org';
  assert.equal((await post(owner,'/admin/security/email',{email:address})).status(),303);
  const items = (await (await fetch(mail+'/api/v1/messages')).json()).messages;
  const notice = items.find(row=>row.To.some(to=>to.Address===address));
  assert(notice);
  const email = await (await fetch(mail+'/api/v1/message/'+notice.ID)).json();
  const token = email.Text.match(/\/admin\/security\/email\/confirm#([\w-]{43})/)[1];
  const mailFixture = site.replace('localhost','127.0.0.1')+'/fixture-mail';
  await owner.route(mailFixture,route=>route.fulfill({contentType:'text/html; charset=utf-8',body:`<a id="fixture-email-link" href="${site}/admin/security/email/confirm#${token}">Открыть письмо</a>`}));
  await owner.goto(mailFixture);
  const publicRequest = owner.waitForRequest(request=>request.method()==='GET' && request.url()===site+'/admin/security/email/confirm');
  await owner.locator('#fixture-email-link').click();
  assert.equal((await (await publicRequest).allHeaders()).cookie,undefined);
  await owner.waitForURL(site+'/admin/security/email/confirm');
  assert.equal(sql('SELECT count(*) FROM staff_notification_email WHERE verified_at IS NOT NULL'),'0');
  const submitted = owner.waitForResponse(response=>response.request().method()==='POST'
    && response.url()===site+'/admin/security/email/confirm');
  await owner.getByRole('button',{name:'Подтвердить адрес'}).click();
  const result = await submitted;
  assert.equal(result.status(),303);
  assert.match(result.headers().location,/email=confirmed/);
  await owner.waitForURL(site+'/admin/security?email=confirmed#staff-email');
  const replay=await post(owner,'/admin/security/email/confirm',{token});
  assert.match(replay.headers().location,/email=expired/);
  assert.equal(sql("SELECT count(*) FROM staff_notification_email WHERE email='workspace-notices@example.org' AND verified_at IS NOT NULL"),'1');
  assert.equal(sql("SELECT count(*) FROM users WHERE email='workspace-notices@example.org'"),'0');
  console.log('PASS admin navigation, mobile drawer, HTMX and independent one-time admin email');
}
