// PAYOUT_FIXTURE=1 TEST_IMAGE=miropencart:payouts node scripts/check-admin-access.mjs
// The harness provides an isolated database, application and virtual authenticator.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {randomUUID,randomBytes,createHash} from 'node:crypto';

export async function checkPayouts({owner,ownerPass,site,app,db,post,docker,sql,enroll}) {
  const payBank=process.env.PAYOUT_TEST_BANK==='tbank'?'tbank':'tochka';
  const home='/admin/payouts';
  const ownerId=sql("select id from users where username='alfa_it'");
  assert.equal(sql("select mode||':'||opening_balance from payout_policy"),'operating:0');
  assert.equal((await owner.request.get(site+home)).status(),200);
  const settings={mode:'operating',bank:payBank,min_business:'3000',min_tochka:'5000',min_tbank:'2500',revision:1,account:''};
  const action=(path,form)=>post(owner,home+path,form);
  assert.equal((await action('/settings',settings)).status(),400);
  const trial={bank:'tbank',rail:'draft',request_id:randomUUID()};
  assert.equal((await action('/trials',trial)).status(),303);
  assert.equal((await action('/trials',trial)).status(),303);
  const item=sql("select id from payout_trial_items where position=1");
  for (const event of ['awaiting_signature','signed','processing','unknown','executed','executed','returned'])
    assert.equal((await action('/trials/'+item,{event})).status(),303);
  assert.equal(sql("select count(*) from payout_trial_events"),'6');
  assert.equal(sql("select count(*) from ledger_entries where entry_type='payout_withdrawal'"),'0');
  // Enrol through the normal owner bootstrap flow in this disposable installation.
  sql("update users set admin_password_only=false where username='alfa_it'");
  const code=docker(['exec',app,'/app/miropencart-app','issue-admin-enrollment-code','alfa_it']);
  await owner.goto(site+'/admin/login'); await owner.locator('#login').fill('alfa_it');
  await owner.locator('#password').fill(ownerPass);
  await owner.locator('form[action="/admin/login"] button:not([type=button])').click();
  await owner.waitForURL(site+'/admin/passkey'); await enroll(owner,code);
  assert.equal((await action('/settings',{...settings,mode:'nominal'})).status(),400);
  assert.equal((await action('/settings',settings)).status(),303);
  assert.equal((await action('/settings',settings)).status(),400);
  console.log('PASS default, stale revision, owner step-up, isolated rehearsal and replay');

  const seller=randomUUID(),order=randomUUID(),line=randomUUID(),agreement=randomUUID(),accountId=randomUUID();
  const inn='7707083893',bik='044525225';
  function validAccount(base,bikOverride=bik) {
    for(let i=0;i<10;i++){
      const n=base+i;
      if ([...bikOverride.slice(-3)+n].reduce((a,c,j)=>a+Number(c)*[7,1,3][j%3],0)%10===0)return n;
    }
  }
  const src=validAccount('4070281000000000000'),dst=validAccount('4070281000000000001');
  const bank={id:'fixture-account',account:src,bik,name:'Тестовый банк',correspondent:'30101810400000000225'};
  sql(`INSERT INTO users(id,username,display_name,ref_code) VALUES('${seller}','fixture_payee','Получатель','fixture-payee');
    INSERT INTO seller_profiles(user_id,public_brand_name,tax_regime,legal_type,legal_name,inn,verified_at) VALUES('${seller}','Тест','usn_no_vat','ooo','ООО Тест','${inn}',now());
    INSERT INTO legal_documents(doc_type,version,title,body_md) VALUES('seller_agency_offer','fixture','Документ','Текст');
    INSERT INTO seller_agreements(id,agreement_number,user_id,kind,legal_doc_id,doc_version,doc_sha256,legal_type,inn,profile_snapshot,sign_method)
      SELECT '${agreement}','fixture','${seller}','joining_statement',id,'1',repeat('0',64),'ooo','${inn}','{}','paper_manual' FROM legal_documents WHERE doc_type='seller_agency_offer' AND version='fixture';
    INSERT INTO orders(id,buyer_id,provider,status,total_kopecks,paid_at) VALUES('${order}','${ownerId}','bank_invoice','paid',400000,now());
    INSERT INTO order_items(id,order_id,module_id,seller_id,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,sale_legal_model,seller_agreement_id)
      SELECT '${line}','${order}',id,'${seller}',400000,400000,60000,340000,'agent','${agreement}' FROM modules WHERE NOT is_demo LIMIT 1;
    INSERT INTO business_orders(order_id,organization_id,bank_id,buyer_data,billing_snapshot,is_test,reconciliation) VALUES('${order}','fixture','ordinary','{}','${JSON.stringify({bank})}',false,'verified');
    INSERT INTO ledger_entries(user_id,order_id,entry_type,amount_kopecks,idempotency_key) VALUES('${seller}','${order}','seller_pending_credit',340000,'${line}:seller_pending_credit');
    INSERT INTO payout_order_routes(order_id,mode,preferred_bank) VALUES('${order}','operating','${payBank}');
    INSERT INTO elba_settings(config,secret_ciphertext) VALUES ('${JSON.stringify({organization:'fixture',test:false,bills:'auto',bank_id:'ordinary',banks:[{...bank,id:'ordinary'},{...bank,id:'nominal',account:validAccount('4070281000000000002')}]})}',decode('00','hex'));
    INSERT INTO payout_nominal_accounts(id,bank,organization,elba_bank_id,contract_reference,registered_by) VALUES('${accountId}','${payBank}','fixture','nominal','demo','${ownerId}');`);
  assert.equal((await action('/beneficiaries',{account:accountId,seller,reference:'beneficiary-1'})).status(),303);
  sql(`update seller_profiles set selling_state='active' where user_id='${seller}';update users set is_seller=true,seller_status='approved' where id='${seller}'`);
  assert.equal((await action('/settings',{...settings,mode:'nominal',revision:2,account:accountId})).status(),400);
  assert.equal((await action('/settings',{...settings,mode:'nominal',revision:2,account:accountId,selected:accountId+'/'+seller})).status(),303);
  assert.equal(sql(`select mode from payout_order_routes where order_id='${order}'`),'operating');
  assert.equal((await action('/credits',{order,account_number:src,beneficiary:'beneficiary-1',operation:'test',amount:'4000',value_date:'2020-01-01'})).status(),400);
  const r={order,report:'Подписанный отчёт 01',request_id:randomUUID()};
  const rec={seller,account:dst,bik,inn,document:'Подписанное заявление 1'};
  assert.equal((await action('/recipient',rec)).status(),303);
  assert.equal((await action('/reserve',r)).status(),400);
  sql(`ALTER TABLE payout_recipient_versions DISABLE TRIGGER payout_recipient_versions_immutable;
    UPDATE payout_recipient_versions SET usable_after=now()-interval '1 hour' WHERE seller_id='${seller}';
    ALTER TABLE payout_recipient_versions ENABLE TRIGGER payout_recipient_versions_immutable;`);
  assert.equal((await action('/reserve',r)).status(),400);
  // Use one closed Moscow period even when the previous month is shorter
  // or crosses midnight in UTC. Never derive paid_at from another clock read.
  const month=sql("select to_char(date_trunc('month',now() at time zone 'Europe/Moscow') - interval '1 month','YYYY-MM')");
  sql(`update payout_policy set starts_at=timestamp '${month}-01 00:00' at time zone 'Europe/Moscow';
      update orders set paid_at=timestamp '${month}-15 12:00' at time zone 'Europe/Moscow' where id='${order}';
      update seller_profiles set selling_state='active' where user_id='${seller}';
      update users set is_seller=true,seller_status='approved' where id='${seller}';`);
  const raw=randomBytes(32);
  const author=await owner.context().browser().newPage();
  sql(`insert into customer_sessions values(decode('${createHash('sha256').update(raw).digest('hex')}','hex'),'${seller}',now()+interval '1 hour',now()+interval '1 hour')`);
  await author.context().addCookies([{url:site,name:'miropencart-customer',value:raw.toString('base64url')}]);
  // Ten small sales share a funding source and must reach the threshold together.
  sql(`update order_items set unit_price_kopecks=40000,line_total_kopecks=40000,platform_fee_kopecks=6000,seller_net_kopecks=34000 where id='${line}';
      alter table ledger_entries disable trigger user;
      update ledger_entries set amount_kopecks=34000 where order_id='${order}' and entry_type='seller_pending_credit';
      alter table ledger_entries enable trigger user;
      update orders set total_kopecks=40000 where id='${order}';`);
  for(let n=1;n<10;n++){
    const o=randomUUID(),i=randomUUID();
    sql(`insert into orders(id,buyer_id,provider,status,total_kopecks,paid_at) select '${o}',buyer_id,provider,status,total_kopecks,paid_at from orders where id='${order}';
       insert into order_items(id,order_id,module_id,seller_id,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,sale_legal_model,seller_agreement_id)
       select '${i}','${o}',module_id,seller_id,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,sale_legal_model,seller_agreement_id from order_items where id='${line}';
       insert into business_orders(order_id,organization_id,bank_id,buyer_data,billing_snapshot,is_test,reconciliation) select '${o}',organization_id,bank_id,buyer_data,billing_snapshot,is_test,reconciliation from business_orders where order_id='${order}';
       insert into payout_order_routes(order_id,mode,preferred_bank) values('${o}','operating','${payBank}');
       insert into ledger_entries(user_id,order_id,entry_type,amount_kopecks,idempotency_key) values('${seller}','${o}','seller_pending_credit',34000,'${i}:seller_pending_credit');`);
  }
  async function expectStatus(response,status){assert.equal(response.status(),status,(await response.text()).slice(0,3500));}
  await expectStatus(await action('/reports',{seller,month}),303);
  let report=sql("select id from current_payout_reports");
  await expectStatus(await post(author,'/seller/payouts/reports/'+report,{decision:'objected',note:'Проверьте продажи'}),303);
  await expectStatus(await action('/reserve',r),400);
  await expectStatus(await action('/reports',{seller,month}),303);
  report=sql("select id from current_payout_reports");
  await expectStatus(await post(author,'/seller/payouts/reports/'+report,{decision:'accepted'}),303);
  await expectStatus(await author.request.get(site+'/seller/payouts'),200);
  await expectStatus(await owner.request.get(site+'/admin/treasury'),200);
  await expectStatus(await post(owner,'/admin/treasury/estimate',{own:'10000',reserve:'1000',rate:'14',days:'365'}),200);
  const draw={action:'request',id:randomUUID(),order:sql(`select order_id from seller_pay_options where seller_id='${seller}'`),sum:'3100.01'};
  for(const sum of ['2999','3400.01','-1','1e9'])await expectStatus(await post(author,'/seller/payouts',{...draw,sum}),400);
  for(const res of await Promise.all([0,1].map(()=>post(author,'/seller/payouts',draw))))await expectStatus(res,303);
  await expectStatus(await post(author,'/seller/payouts',{...draw,id:randomUUID()}),400);
  await expectStatus(await action('/reserve',r),400);
  await expectStatus(await post(author,'/seller/payouts',{action:'cancel',id:draw.id}),303);
  await expectStatus(await post(author,'/seller/payouts',{action:'schedule',cadence:'weekly'}),303);
  await expectStatus(await post(author,'/seller/payouts',{action:'schedule',cadence:'manual'}),303);
  console.log('PASS author threshold, partial request, duplicate, cancellation, schedule and treasury');

  const when=()=>new Date().toISOString();
  const uploaded=async(doc)=>owner.request.post(site+home+'/statements',{headers:{Origin:site},maxRedirects:0,multipart:{statement:{name:'statement.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(doc))}}});
  function sheet(account,closing,movements=[],beneficiary='',as_of=when()){return {bank:payBank,bik,account,as_of,currency:'RUB',closing_kopecks:closing,movements,beneficiary,reference:randomUUID()};}
  const initial=sheet(src,400000,[],'',new Date(Date.now()-3600000).toISOString());
  for(let k=0;k<2;k++)await expectStatus(await uploaded(initial),303);
  await expectStatus(await action('/reserve',{order:draw.order,request_id:draw.id}),400);
  if(process.env.PAYOUT_AUTO_FIXTURE==='1'){
    const second={...draw,id:randomUUID()};
    await expectStatus(await post(author,'/seller/payouts',second),303);
    await author.close();
    docker(['restart',app]);
    for(let i=0;i<60 && sql(`select state from seller_pay_requests where id='${second.id}'`)==='queued';i++) await new Promise(r=>setTimeout(r,500));
    assert.equal(sql(`select state,automatic from seller_pay_requests where id='${second.id}'`),'reserved|t');
    assert.equal(sql(`select sum(amount) from payout_allocations where instruction_id='${second.id}'`),'310001');
    console.log('PASS automatic partial reservation of 310001 kopecks, cancelled request cannot reserve');
    return;
  }
  await author.close();
  const both=await Promise.all([r,r].map(x=>action('/reserve',x)));for(const res of both)await expectStatus(res,303);
  await expectStatus(await action('/reserve',{...r,request_id:randomUUID()}),400);
  assert.equal(sql('select count(*) from payout_allocations'),'10');
  const id=r.request_id,file={recipient_bik:bik,recipient_account:dst,bank_name:'Банк',correspondent:bank.correspondent};
  const other=sql(`select order_id from payout_sale_balances where seller_id='${seller}' and order_id<>'${order}' limit 1`);
  sql(`update orders set status='refunded' where id='${other}'`);
  await expectStatus(await action('/'+id+'/export',file),400);
  sql(`update orders set status='paid' where id='${other}'`);
  // Keep the synthetic large instruction inside a rolled-back transaction.
  sql(`BEGIN;
    INSERT INTO payout_instructions(id,item_id,order_id,seller_id,mode,bank,source_digest,beneficiary_ref,recipient_digest,
      amount,report_ref,reserved_by,recipient_version,recipient_name,recipient_inn,recipient_kpp,source_account,source_bik)
    SELECT '01111111-2222-7333-8444-555555555555',item_id,order_id,seller_id,mode,bank,source_digest,beneficiary_ref,recipient_digest,
      15000000,report_ref,reserved_by,recipient_version,recipient_name,recipient_inn,recipient_kpp,source_account,source_bik FROM payout_instructions WHERE id='${id}';
    DO $$DECLARE trial uuid:='01111111-2222-7333-8444-555555555555'; BEGIN
      IF NOT payout_needs_approval(trial) THEN RAISE EXCEPTION 'Missing approval at inclusive threshold'; END IF;
      BEGIN
        INSERT INTO payout_exports(instruction_id,digest) VALUES(trial,repeat('a',64));
        RAISE EXCEPTION 'Large export passed without owner approval';
      EXCEPTION WHEN check_violation THEN NULL; END;
      INSERT INTO payout_owner_approvals(instruction_id,owner_id) VALUES(trial,'${ownerId}');
      INSERT INTO payout_exports(instruction_id,digest) VALUES(trial,repeat('a',64));
    END $$; ROLLBACK;`);
  const download=await action('/'+id+'/export',file);
  assert.equal(download.status(),200,await download.text());const bytes=await download.body();
  assert.ok(new TextDecoder('windows-1251').decode(bytes).includes('Сумма=3400.00'));
  await expectStatus(await action('/'+id+'/event',{kind:'rejected',evidence:'файл остался в банке'}),400);
  await expectStatus(await action('/'+id+'/event',{kind:'unknown',evidence:'Уточняется'}),303);
  const archive=await owner.request.post(site+home+'/'+id+'/archive',{headers:{Origin:site},multipart:{original:''}});
  assert.equal(archive.status(),200);assert.ok(bytes.equals(await archive.body()));
  // A pre-upgrade export may have only its SHA-256. Restore exactly its original.
  sql(`alter table payout_archives disable trigger user; delete from payout_archives where instruction_id='${id}'; alter table payout_archives enable trigger user`);
  const restore=buffer=>owner.request.post(site+home+'/'+id+'/archive',{headers:{Origin:site},multipart:{original:{name:'payment.txt',mimeType:'application/octet-stream',buffer}}});
  await expectStatus(await restore(Buffer.from('different file')),400);
  const restored=await restore(bytes);assert.equal(restored.status(),200);assert.ok(bytes.equals(await restored.body()));
  const date=sql("select (now() at time zone 'Europe/Moscow')::date");
  const payment={kind:'executed',operation:'stmt-1',document:id,amount:'3400',source_bik:bik,source_account:src,recipient_bik:bik,recipient_account:dst,beneficiary:'',date};
  await expectStatus(await action('/'+id+'/statement',payment),400);
  function movement(document,operation,direction,amount,extra={}){
    return {document,operation,direction,amount_kopecks:amount,booked_at:when(),counterparty_bik:bik,counterparty_account:dst,...extra};
  }
  const debit=movement(id,'stmt-1','debit',340000);
  await expectStatus(await uploaded(sheet(src,60000,[debit])),303);
  for(let k=0;k<2;k++)await expectStatus(await action('/'+id+'/statement',payment),303);
  for(const [op,amt] of [['return-1',100000],['return-2',240000]]){
    const credit=movement(id,op,'credit',amt,{reverses:'stmt-1'});
    if (op==='return-1') {
      const bankStatement=sheet(src,160000,[{...credit,document:null,reverses:null}]);
      await expectStatus(await uploaded(bankStatement),303);
      sql(`alter table payout_bank_statements disable trigger user;
          update payout_bank_statements set bank_api=true where reference='${bankStatement.reference}';
          alter table payout_bank_statements enable trigger user`);
      await expectStatus(await action('/'+id+'/statement',{operation:op}),400);
    }
    await expectStatus(await uploaded(sheet(src,op==='return-1'?160000:400000,[credit])),303);
    await expectStatus(await action('/'+id+'/statement',{...payment,kind:'returned',operation:op,amount:String(amt/100)}),303);
  }
  assert.equal(sql("select sum(amount_kopecks) from ledger_entries where entry_type='payout_withdrawal'"),'0');
  assert.equal(sql("select count(*) from payout_bank_return_evidence"),'1');
  console.log('PASS imported API credit requires independent matching evidence, then reconciles exactly once');
  const released=randomUUID();
  await expectStatus(await action('/reserve',{...r,request_id:released}),303);
  await expectStatus(await action('/'+released+'/event',{kind:'canceled',evidence:'До передачи файла'}),303);
  await expectStatus(await uploaded(sheet(src,20000,[movement(released,'late-1','debit',340000)])),303);
  await expectStatus(await action('/'+released+'/statement',{operation:'late-1'}),303);
  assert.equal(sql(`select count(*) from payout_incidents where instruction_id='${released}'`),'1');
  await expectStatus(await uploaded(sheet(src,20000,[movement(released,'late-return','credit',340000,{reverses:'late-1'})])),303);
  await expectStatus(await action('/'+released+'/statement',{operation:'late-return'}),303);
  const old=sheet(src,99999999,[],'',new Date(Date.now()-1800000).toISOString());
  await expectStatus(await uploaded(old),303);
  await expectStatus(await action('/reserve',{...r,request_id:randomUUID()}),400);
  console.log('PASS refund on sibling order, late debit incident, late return, stale bank balance cannot override current balance');
  console.log('PASS accepted report, 10 small sales, encrypted archive, quarantine, imported debit and two partial returns');

  const source=validAccount('4070281000000000002');
  const dbIp=docker(['inspect','-f','{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}',db]);
  const fixtureUrl='postgres://postgres:fixture@'+dbIp+':5432/market';
  const buyer=await owner.context().browser().newPage();
  const buyerId=randomUUID(),buyerToken=randomBytes(32);
  sql(`insert into users(id,username,display_name,email,email_verified_at,ref_code) values('${buyerId}','fixture_buyer','Покупатель','buyer@example.org',now(),'fixture-buyer');
    insert into customer_sessions values(decode('${createHash('sha256').update(buyerToken).digest('hex')}','hex'),'${buyerId}',now()+interval '1 hour',now()+interval '1 hour');
    insert into modules(seller_id,category_id,slug,title,short_summary,price_kopecks,status,checkout_ready)
      select '${seller}',id,'fixture-bank-module','Тестовый модуль','Сверка покупки',400000,'published',true from categories limit 1;`);
  sql(`update modules set current_version='1.0' where slug='fixture-bank-module';
      insert into module_releases(module_id,version,storage_key,file_size_bytes,sha256_hex,security_scan_status,release_status)
      select id,current_version,'fixture/test.zip',1,repeat('0',64),'blocked','quarantined'
      from modules where slug='fixture-bank-module';`);
  await buyer.context().addCookies([{url:site,name:'miropencart-customer',value:buyerToken.toString('base64url')}]);
  for(let n=1;n<=2;n++){
    const nominal=randomUUID(),bill=randomUUID();
    const checkout={request_id:nominal,quantity:1,domains:'store.example',payment_method:'bill',company_name:'ООО Фикстура',company_inn:'7707083893',company_kpp:'770701001',company_address:'Тестовый город, 1'};
    if(n===1){
      await expectStatus(await post(buyer,'/checkout/fixture-bank-module',checkout),404);
      assert.equal(sql(`select count(*) from orders where id='${nominal}'`),'0');
      sql(`update module_releases set security_scan_status='clean',release_status='approved'
          where module_id=(select id from modules where slug='fixture-bank-module');`);
    }
    await expectStatus(await post(buyer,'/checkout/fixture-bank-module',checkout),303);
    await expectStatus(await post(buyer,'/checkout/fixture-bank-module',checkout),303);
    assert.equal(sql(`select mode from payout_order_routes where order_id='${nominal}'`),'nominal');
    // Simulate only the external issuer assigning its document number.
    sql(`update elba_documents set provider_id='${bill}',status='issued' where order_id='${nominal}' and kind='bill'`);
    if(n===2)await expectStatus(await action('/settings',{...settings,revision:3}),303);
    const sendNews=()=>{
      const output=execFileSync('scripts/miro-cargo',[
        'test','--offline','--locked','--bin','miropencart-app',
        'services::elba::worker::payout_fixture::deliver_bank_news','--','--ignored','--exact'
      ],{env:{...process.env,DATABASE_URL:fixtureUrl,PAYOUT_FIXTURE_DATABASE_URL:fixtureUrl,
        PAYOUT_FIXTURE_BILL:bill,PAYOUT_FIXTURE_EVENT:String(n)},encoding:'utf8',stdio:['ignore','pipe','pipe']});
      assert.match(output,/test result: ok\. 1 passed;/);
    };
    if(n===1)sendNews();
    const c={order:nominal,account_number:source,beneficiary:'beneficiary-1',operation:'credit-'+n,value_date:date,amount:'4000'};
    await expectStatus(await action('/credits',c),400);
    await expectStatus(await uploaded(sheet(source,400000*n,[movement(nominal,c.operation,'credit',400000,{beneficiary:c.beneficiary})],c.beneficiary)),303);
    await expectStatus(await action('/credits',c),303);
    assert.equal(sql(`select status from orders where id='${nominal}'`),'pending');
    sendNews();sendNews();
    await expectStatus(await buyer.request.get(site+'/account/orders/'+nominal),200);
    assert.equal(sql(`select status from orders where id='${nominal}'`),'paid');
    assert.equal(sql(`select count(*) from ledger_entries where order_id='${nominal}' and entry_type='seller_pending_credit'`),'1');
  }
  const expiredRequest = randomUUID();
  sql(`INSERT INTO payout_npd_requests(id,seller_id,inn,check_date,requested_by)
      VALUES ('${expiredRequest}','${seller}','${inn}',(now() AT TIME ZONE 'Europe/Moscow')::date-1,'${ownerId}')`);
  docker(['restart',app]);
  let requestState;
  for (let i=0;i<45;i++) {
    requestState=sql(`SELECT state||':'||attempts FROM payout_npd_requests WHERE id='${expiredRequest}'`);
    if (requestState==='expired:0') break;
    await new Promise(resolve=>setTimeout(resolve,1000));
  }
  assert.equal(requestState,'expired:0');
  console.log('PASS stale NPD request expired on restart without contacting FNS');
  await buyer.close();
  console.log('PASS checkout through storefront, real Elba worker with loopback bank fixture, both arrival orders, replay and frozen nominal route');
  if (process.env.NPD_FIXTURE==='1') {
    const {checkNpdRegister}=await import('./check-npd-register.mjs');
    await checkNpdRegister({owner,site,post,sql,ownerId,payBank,bik,src,dst,bank});
  }
  await expectStatus(await owner.request.get(site+home),200);
  const transferPath='/admin/exchange/transfers';
  const deal=randomUUID(), buyer_inn='7703389295';
  sql(`INSERT INTO exchange_deals(id,deal_number,buyer_id,executor_id,title,settlement_channel,fee_tier,gross_kopecks,applied_fee_bps,platform_fee_kopecks,executor_net_kopecks,status)
    VALUES('${deal}','agent-test','${ownerId}','${seller}','Test','agent_transfer','standard',10000,1000,1000,9000,'awaiting_funding')`);
  const issue={deal,agreement:'fixture',bank:payBank,bik,account:src,buyer_inn,verified:'yes'};
  await expectStatus(await post(owner,transferPath,{...issue,agreement:'wrong'}),400);
  await expectStatus(await post(owner,transferPath,issue),303);
  await expectStatus(await post(owner,transferPath,issue),400);
  await new Promise(resolve=>setTimeout(resolve,30));
  const movements=[9999,10000].map((n,j)=>movement(deal,'agent-'+j,'credit',n,{counterparty_inn:buyer_inn}));
  await expectStatus(await uploaded(sheet(src,990000,movements)),303);
  for(const [j,expected] of [[0,400],[1,303],[1,400]]){
    const posting=sql(`select id from payout_bank_postings where operation='agent-${j}'`);
    await expectStatus(await post(owner,transferPath,{deal,posting,verified:'yes'}),expected);
  }
  assert.equal(sql(`select status||':'||payment_hold_status from exchange_deals where id='${deal}'`),'in_progress:agent_received');
  console.log('PASS agency agreement, duplicate invoice, wrong amount, reconciled statement and replay');
  const apiDeal=randomUUID();
  sql(`INSERT INTO exchange_deals(id,deal_number,buyer_id,executor_id,title,settlement_channel,fee_tier,gross_kopecks,applied_fee_bps,platform_fee_kopecks,executor_net_kopecks,status)
    VALUES('${apiDeal}','agent-api','${ownerId}','${seller}','Test','agent_transfer','standard',10000,1000,1000,9000,'awaiting_funding')`);
  await expectStatus(await post(owner,transferPath,{...issue,deal:apiDeal}),303);
  const marker=sql(`select payment_ref from exchange_agent_invoices where deal_id='${apiDeal}'`);
  const reconcile=()=>sql(`select reconcile_agent_bank(bank,account_digest,'${ownerId}') from exchange_agent_invoices where deal_id='${apiDeal}'`);
  assert.equal(reconcile(),'0');
  function booked(id,dir,total,tax,op) {
    sql(`WITH b AS (INSERT INTO payout_bank_statements(bank,source_digest,beneficiary,reference,as_of,closing,digest,actor,bank_api)
      SELECT bank,account_digest,'','${op}',clock_timestamp(),0,'fixture','${ownerId}',true FROM exchange_agent_invoices WHERE deal_id='${apiDeal}' RETURNING *)
      INSERT INTO payout_bank_postings(statement_id,bank,source_digest,beneficiary,operation,booked_at,direction,currency,amount,counterparty_digest,document,counterparty_inn)
      SELECT b.id,b.bank,b.source_digest,'','${op}',CASE WHEN b.bank='tochka' THEN date_trunc('day',now(),'Europe/Moscow') ELSE now() END,'${dir}','RUB',${total},
      (SELECT recipient_digest FROM payout_recipient_versions WHERE seller_id='${seller}' ORDER BY id DESC LIMIT 1),${id===null?'null':"'"+id+"'"},'${tax}' FROM b`);
  }
  booked(marker,'credit',10000,buyer_inn,'agent-api-in');
  assert.equal(reconcile(),'1');
  assert.equal(reconcile(),'0');
  sql(`INSERT INTO exchange_settlement_queue(deal_id,buyer_refund,executor_net,platform_fee) VALUES('${apiDeal}',2000,7200,800)`);
  await expectStatus(await post(owner,transferPath,{deal:apiDeal,prepare:"yes",verified:"yes"}),400);
  sql(`UPDATE exchange_deals SET status='completed' WHERE id='${apiDeal}'`);
  const review={deal:apiDeal,prepare:'yes',verified:'yes'};
  await expectStatus(await post(owner,transferPath,review),303);
  await expectStatus(await post(owner,transferPath,review),400);
  const leg=k=>sql(`select id from exchange_agent_legs where deal_id='${apiDeal}' and kind='${k}'`);
  booked(leg('author'),'debit',7200,inn,'agent-api-out');
  assert.equal(reconcile(),'0');
  assert.equal(sql(`select state from exchange_settlement_queue where deal_id='${apiDeal}'`),'submitted');
  booked(leg('refund'),'debit',2000,buyer_inn,'agent-api-refund');
  assert.equal(reconcile(),'1');
  assert.equal(reconcile(),'0');
  assert.equal(sql(`select state from exchange_settlement_queue where deal_id='${apiDeal}'`),'confirmed');
  await expectStatus(await owner.request.get(site+transferPath),200);
  assert.equal(sql("select count(*) from exchange_agent_alerts"),'0');
  booked(leg('refund'),'debit',2000,buyer_inn,'agent-api-late');
  assert.equal(reconcile(),'0');
  assert.equal(sql("select count(*) from exchange_agent_alerts"),'1');
  assert.equal(sql("select count(*) from exchange_agent_debits"),'2');
  console.log('PASS bank API funding, split payout, partial settlement, refund and replay');
  const route='/admin/payments/settlement';
  await expectStatus(await owner.request.get(site+route),200);
  const banks=['044525974','044525104','044030653','046577904'].map((bik,i)=>({
    ...bank,id:'business-'+i,bik,account:validAccount('407028100000000000'+i,bik)
  }));
  sql(`UPDATE elba_settings SET config=jsonb_set(config,'{banks}','${JSON.stringify(banks)}'::jsonb)`);
  const policy={base:'tbank',market:'inherit',support:'kontur',exchange:'sber',proposal:'tochka',scope:'exchange',revision:'0'};
  await expectStatus(await post(owner,route,{...policy,base:'unknown'}),400);
  await expectStatus(await post(owner,route,policy),303);
  await expectStatus(await post(owner,route,policy),400);
  assert.equal(sql("select config->>'bank_id' from elba_settings"),'business-0');
  await expectStatus(await owner.request.get(site+route),200);
  const frozen=randomUUID();
  sql(`INSERT INTO exchange_deals(id,deal_number,buyer_id,executor_id,title,settlement_channel,fee_tier,gross_kopecks,applied_fee_bps,platform_fee_kopecks,executor_net_kopecks,status)
    VALUES('${frozen}','agent-route','${ownerId}','${seller}','Test','agent_transfer','standard',10000,1000,1000,9000,'awaiting_funding')`);
  await expectStatus(await post(owner,route,{...policy,revision:sql("select max(revision) from settlement_profiles"),exchange:'inherit',base:'tochka'}),303);
  assert.equal(sql("select preferred_bank from payout_policy"),'tochka');
  assert.equal(sql(`select bank||':'||account from agent_bill_accounts where deal_id='${frozen}'`),'sber:'+banks[2].account);
  await expectStatus(await post(owner,transferPath,{...issue,deal:frozen}),400);
  await expectStatus(await owner.request.get(site+transferPath),200);
  console.log('PASS settlement policy, bank overrides, stale revision, frozen deal and mismatched account');
  const oid=randomUUID(), treasury='/admin/treasury';
  sql(`INSERT INTO orders(id,buyer_id,provider,status,total_kopecks,paid_at,external_payment_id)
    VALUES ('${oid}','${ownerId}','cloudpayments','paid',1000000,now(),'123411');
    INSERT INTO order_items(id,order_id,module_id,seller_id,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,sale_legal_model,seller_agreement_id)
    SELECT '${randomUUID()}','${oid}',module_id,seller_id,1000000,1000000,150000,850000,'agent',seller_agreement_id FROM order_items WHERE id='${line}';
    INSERT INTO cloudpayments_orders(order_id,is_test,email,fiscal_source,terminal_public_id,checked_transaction_id,checked_at)
    VALUES ('${oid}',false,'fake@example.org','cloud_kassir_own_kkt','fake','123411',now());
    INSERT INTO cloudpayments_refunds(transaction_id,order_id,amount_kopecks,occurred_at) VALUES('123412','${oid}',200000,now());
    INSERT INTO ledger_entries(user_id,order_id,entry_type,amount_kopecks,idempotency_key)
    VALUES(NULL,'${oid}','refund_debit',-30000,'cloud-refund:123412:platform'),('${seller}','${oid}','refund_debit',-170000,'cloud-refund:123412:seller');`);
  booked(null,'credit',770000,inn,'cp-credit');
  const posting=sql("select id from payout_bank_postings where operation='cp-credit'");
  const day=sql("select (now() at time zone 'Europe/Moscow')::date");
  const csv=`batch_id,settled_on,transaction_id,order_id,kind,gross_kopecks,fee_kopecks,net_kopecks
abc,${day},123411,${oid},payment,1000000,30000,970000
abc,${day},123412,${oid},refund,-200000,0,-200000`;
  const upload=(data,payer=inn)=>owner.request.post(site+treasury,{headers:{Origin:site},maxRedirects:0,multipart:{posting,payer,csv:{name:'cp.csv',mimeType:'text/csv',buffer:Buffer.from(data)}}});
  await expectStatus(await upload(csv,buyer_inn),400);
  await expectStatus(await upload(csv.replace('30000,970000','30001,969999')),400);
  await expectStatus(await upload(csv),303);
  await expectStatus(await upload(csv),400);
  assert.equal(sql("select income,principal,net from cp_summary where batch='abc'"),'120000|680000|770000');
  const reviewTax=income=>post(owner,treasury+'/review',{batch:'abc',income,verified:'yes'});
  await expectStatus(await reviewTax('770000'),400);
  const compare=values=>post(owner,treasury+'/compare',{values,verified:'yes'});
  await expectStatus(await compare('abc;1200,00\nzzz;1'),400);
  assert.equal(sql("select count(*) from cp_tax_reviews where batch='abc'"),'0');
  await expectStatus(await compare('abc;7700'),400);
  await expectStatus(await compare('abc;1200,00'),303);
  await expectStatus(await reviewTax('120000'),400);
  await expectStatus(await owner.request.get(site+treasury+'/export'),200);
  const taxRegister=await owner.request.get(site+treasury+'/register');await expectStatus(taxRegister,200);
  assert.match(await taxRegister.text(),/;abc;[a-z]+;2;8000,00;300,00;7700,00;6800,00;1200,00;/);
  for(let n=0;n<2;n++)await expectStatus(await post(owner,treasury+'/refresh',{}),303);
  assert.equal(sql('select count(*) from treasury_refresh'),'1');
  await expectStatus(await owner.request.get(site+treasury),200);
  assert.equal(sql(`select count(*) from cp_release where sale='${oid}'`),'0');
  console.log('PASS CP settlement, partial refund, payer, bank amount, replay, tax split, fiscal hold');
}
