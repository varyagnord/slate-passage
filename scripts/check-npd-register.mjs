import assert from 'node:assert/strict';
import {createHash,createHmac,randomBytes,randomUUID} from 'node:crypto';

// All payments and statements below are disposable fixtures. The cash-register
// worker has no public ID in this harness, so it cannot make external requests.
export async function checkNpdRegister({owner,site,post,sql,ownerId,payBank,bik,src,dst,bank}) {
  const home='/admin/payouts/npd-register';
  const client=await owner.context().browser().newPage();
  const author=await owner.context().browser().newPage();
  const [seller,customer,product,agreement,pilot,card,invoice,bill,cardLine,invoiceLine]=Array.from({length:10},randomUUID);
  const ownInn='500100732259',buyerInn='7707083893';
  // Use the frozen source digest from the existing statement fixture.
  const sourceDigest=sql(`select source_digest from payout_bank_statements where bank='${payBank}' and beneficiary='' order by as_of desc limit 1`);
  assert.ok(sourceDigest);
  const date=sql("select to_char(date_trunc('month',now() AT TIME ZONE 'Europe/Moscow') - interval '20 days','YYYY-MM-DD')");
  const month=date.slice(0,7);
  const stamp=date+' 09:00:00';
  const buyer={name:'ООО Фикстура',inn:buyerInn,kpp:'770701001',address:'Тестовый город, 1'};
  const fiscal={cloudpayments:{customerReceipt:{Items:[{label:'Право использования модуля',amount:7000,price:7000,quantity:1,method:4,object:9,AgentSign:6,PurveyorData:{Inn:ownInn,Name:'Автор фикстуры',Phone:'+79999999999'}}],amounts:{electronic:7000}}}};
  const digest=raw=>createHash('sha256').update(raw).digest('hex');
  const accountToken=randomBytes(32);
  sql(`INSERT INTO users(id,username,display_name,email,email_verified_at,is_seller,seller_status,ref_code) VALUES
    ('${seller}','npd_fixture','Автор НПД','npd-author@example.org',now(),true,'approved','npd-fixture'),
    ('${customer}','npd_customer','Покупатель НПД','npd-buyer@example.org',now(),false,'approved','npd-customer');
    INSERT INTO customer_sessions VALUES(decode('${digest(accountToken)}','hex'),'${seller}',now()+interval '1 hour',now()+interval '1 hour');
    INSERT INTO seller_profiles(user_id,public_brand_name,tax_regime,legal_type,legal_name,inn,verified_at,selling_state,npd_own_work_confirmed_at)
       VALUES ('${seller}','НПД автор','npd','self_employed_npd','Автор фикстуры','${ownInn}',now(),'active',now());
    UPDATE payout_npd_requests SET state='active' WHERE seller_id='${seller}';
    INSERT INTO taxpayer_checks(inn,check_kind,check_date,status,raw_payload)
       VALUES ('${ownInn}','fns_npd',(now() AT TIME ZONE 'Europe/Moscow')::date,'npd_active','{}');
    INSERT INTO payout_npd_evidence(seller_id,inn,business_day,outside_income,evidence_ref,owner_id)
       VALUES ('${seller}','${ownInn}',(now() AT TIME ZONE 'Europe/Moscow')::date,0,'Тест НПД','${ownerId}');
    INSERT INTO seller_agreements(id,agreement_number,user_id,kind,legal_doc_id,doc_version,doc_sha256,legal_type,inn,profile_snapshot,sign_method)
      SELECT '${agreement}','npd-mixed-fixture','${seller}','joining_statement',id,'1',repeat('0',64),'self_employed_npd','${ownInn}','{}','paper_manual'
      FROM legal_documents WHERE doc_type='seller_agency_offer' AND version='fixture';
    INSERT INTO modules(id,seller_id,category_id,slug,title,short_summary,price_kopecks,status,checkout_ready)
      SELECT '${product}','${seller}',id,'npd-fixture-module','Модуль НПД','Контроль смешанной выплаты',700000,'published',true FROM categories LIMIT 1;
    INSERT INTO npd_pilots(id,module_id,seller_id,card_buyer,invoice_buyer,invoice_inn,exemption_ref,acquiring_ref,opened_by)
      VALUES ('${pilot}','${product}','${seller}','${customer}','${customer}','${buyerInn}','Проверено в стенде','Тестовый терминал','${ownerId}');
    INSERT INTO orders(id,buyer_id,provider,buyer_kind,status,total_kopecks,created_at,fiscal_receipt_payload)
      VALUES ('${card}','${customer}','cloudpayments','b2c_individual','pending',700000,'${date} 08:00:00Z','${JSON.stringify(fiscal)}'),
             ('${invoice}','${customer}','bank_invoice','b2b_entity','pending',300000,'${date} 08:00:00Z','{}');
    INSERT INTO order_items(id,order_id,module_id,seller_id,qty,unit_price_kopecks,line_total_kopecks,platform_fee_kopecks,seller_net_kopecks,sale_legal_model,seller_agreement_id)
      VALUES ('${cardLine}','${card}','${product}','${seller}',1,700000,700000,105000,595000,'agent','${agreement}'),
             ('${invoiceLine}','${invoice}','${product}','${seller}',1,300000,300000,45000,255000,'agent','${agreement}');
    INSERT INTO payout_order_routes(order_id,mode,preferred_bank) VALUES ('${card}','operating','${payBank}'),('${invoice}','operating','${payBank}');
    INSERT INTO npd_orders(order_id,pilot_id,kind,buyer_inn,buyer_name,seller_inn,seller_agreement,account_digest,bank,source_bik,source_account)
      VALUES ('${card}','${pilot}','b2c_individual',NULL,NULL,'${ownInn}','${agreement}','${sourceDigest}','${payBank}','${bik}','${src}'),
      ('${invoice}','${pilot}','b2b_entity','${buyerInn}','ООО Фикстура','${ownInn}','${agreement}','${sourceDigest}','${payBank}','${bik}','${src}');
    INSERT INTO cloudpayments_orders(order_id,is_test,email,fiscal_source,terminal_public_id,checked_transaction_id,checked_at)
      VALUES ('${card}',false,'npd-buyer@example.org','npd_kkt','npd-cp-fixture','8765111',now());
    INSERT INTO business_orders(order_id,organization_id,bank_id,buyer_data,billing_snapshot,is_test,reconciliation)
      VALUES ('${invoice}','fixture','ordinary','${JSON.stringify(buyer)}','${JSON.stringify({bank,vat:'withoutNds',close_kind:'upd2',is_agent_sale:true})}',false,'waiting');
    INSERT INTO elba_documents(order_id,organization_id,kind,document_number,status,provider_id)
      VALUES ('${invoice}','fixture','bill','NPD-MIXED-FIXTURE','issued','${bill}');`);
  async function expect(response,status) {assert.equal(response.status(),status,(await response.text()).match(/<main[\s\S]*?<\/main>/)?.[0] ?? (await response.text()).slice(0,1000));}
  await author.context().addCookies([{url:site,name:'miropencart-customer',value:accountToken.toString('base64url')}]);
  await expect(await client.request.get(site+home,{maxRedirects:0}),303);
  await expect(await owner.request.get(site+home),200);
  assert.match(await (await owner.request.get(site+home)).text(),/Модуль НПД/);
  const hook=async(path,data,secret)=>{
    const payload=new URLSearchParams(data).toString();
    return client.request.post(site+path,{data:payload,headers:{'Content-Type':'application/x-www-form-urlencoded',
      'Content-Hmac':createHmac('sha256',secret).update(payload).digest('base64')}});
  };
  const payment={InvoiceId:card,AccountId:customer,Amount:'7000.00',Currency:'RUB',TestMode:'0',
    Status:'Completed',TransactionId:'8765111',OperationType:'Payment',DateTime:stamp};
  await expect(await hook('/webhooks/cloudpayments/pay',payment,'npd-cp-fixture-secret'),200);
  await expect(await hook('/webhooks/cloudpayments/pay',payment,'npd-cp-fixture-secret'),200);
  assert.equal(sql(`select count(*) from npd_receipt_jobs where order_id='${card}'`),'1');
  async function received(operation,number,amount,type) {
    // Simulate transport to the cash register independently from the bank.
    const job=sql(`update npd_receipt_jobs set state='sending',first_attempt=now() where order_id='${card}' and operation='${operation}' returning id`);
    const data={Id:'npd-fiscal-'+number,InvoiceId:job,AccountId:customer,Type:type,Amount:amount,
      Inn:'2900000310',FiscalNumber:'9999078902005454',DocumentNumber:String(number),FiscalSign:'1234567890',Url:'https://receipt.example/'+number};
    const sign=(payload,secret='npd-kkt-fixture-secret')=>hook('/webhooks/npd-kkt/receipt',payload,secret);
    await expect(await sign(data,'wrong'),403);
    await expect(await sign({...data,Amount:'1.00'}),409);
    await expect(await sign(data),200);
    await expect(await sign(data),200);
  }
  await received('sale',71,'7000.00','Income');

  const movement=(operation,direction,amount,document,at)=>({operation,direction,amount_kopecks:amount,document,
    booked_at:at,counterparty_bik:bik,counterparty_account:dst,counterparty_inn:buyerInn});
  const operations=[movement('npd-card-credit','credit',686000,null,date+'T10:00:00Z'),
    movement('npd-bill-credit','credit',300000,invoice,date+'T10:00:00Z'),
    movement('npd-bill-return','debit',50000,invoice,new Date(Date.now()-120000).toISOString())];
  const statement={bank:payBank,bik,account:src,currency:'RUB',reference:'npd-mixed-fixture',
    as_of:new Date(Date.now()-1000).toISOString(),closing_kopecks:2000000,movements:operations};
  await expect(await owner.request.post(site+'/admin/payouts/statements',{headers:{Origin:site},maxRedirects:0,multipart:{
    statement:{name:'statement.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify(statement))}}}),303);
  const movementId=id=>sql(`select id from payout_bank_postings where operation='${id}'`);
  const fund=(id,lines)=>post(owner,home+'/fund',{posting:movementId(id),orders:lines,evidence:'Сверка НПД '+id});
  await expect(await fund('npd-card-credit',card+' 0'),400);
  await expect(await fund('npd-card-credit',card+' 140.00'),303);
  await expect(await fund('npd-bill-credit',invoice+' 0'),303);
  assert.equal(sql(`select status from orders where id='${invoice}'`),'paid');
  await expect(await fund('npd-card-credit',card+' 140.00'),303);
  await expect(await fund('npd-card-credit',card+' 140.01'),400);
  await expect(await post(owner,'/admin/payouts/reports',{seller,month}),303);
  const oldReport=sql(`select id from current_payout_reports where seller_id='${seller}'`);
  await expect(await post(author,'/seller/payouts/reports/'+oldReport,{decision:'accepted'}),303);


  const bankRefund={order:invoice,posting:movementId('npd-bill-return'),evidence:'Банк возврат НПД'};
  await expect(await post(owner,home+'/refund',bankRefund),303);
  await expect(await post(owner,home+'/refund',bankRefund),303);
  const refund={InvoiceId:card,AccountId:customer,Amount:'1000.00',Currency:'RUB',TestMode:'0',
    TransactionId:'8765112',PaymentTransactionId:'8765111',OperationType:'Refund',DateTime:new Date(Date.now()-120000).toISOString()};
  await expect(await hook('/webhooks/cloudpayments/refund',refund,'npd-cp-fixture-secret'),200);
  await expect(await hook('/webhooks/cloudpayments/refund',refund,'npd-cp-fixture-secret'),200);
  await received('cloud:8765112',72,'1000.00','IncomeReturn');
  const detail=await owner.request.get(site+"/admin/payments/refunds?order="+card);
  await expect(detail,200);
  const html=await detail.text();
  assert.match(html,/Списано у автора/);
  assert.doesNotMatch(html,/Остановлено до сверки/);
  assert.equal(sql(`select -sum(amount_kopecks) from ledger_entries where order_id='${card}' and entry_type='refund_debit'`),"100000");
  assert.equal(sql(`select string_agg(rate||':'||period||':'||amount,';' order by rate,operation<>'sale') from npd_tax_events where seller_id='${seller}'`),
    `4:${month}-01:700000;4:${month}-01:-100000;6:${month}-01:300000;6:${month}-01:-50000`);
  const exportResult=await author.request.get(site+'/seller/payouts/npd/export/'+month);
  await expect(exportResult,200);
  assert.match(await exportResult.text(),new RegExp(`6,${buyerInn}`));
  assert.doesNotMatch(await exportResult.text(),/npd-buyer@example.org/);

  await expect(await post(owner,'/admin/payouts/recipient',{seller,account:dst,bik,inn:ownInn,document:'Реквизиты НПД'}),303);
  sql(`ALTER TABLE payout_recipient_versions DISABLE TRIGGER payout_recipient_versions_immutable;
    UPDATE payout_recipient_versions SET usable_after=now()-interval '1 hour' WHERE seller_id='${seller}';
    ALTER TABLE payout_recipient_versions ENABLE TRIGGER payout_recipient_versions_immutable;
    ALTER TABLE ledger_entries DISABLE TRIGGER USER;
    UPDATE ledger_entries SET available_after=now()-interval '1 hour' WHERE user_id='${seller}' AND entry_type='seller_pending_credit';
    ALTER TABLE ledger_entries ENABLE TRIGGER USER;`);
  await expect(await post(owner,'/admin/payouts/reports',{seller,month}),303);
  const report=sql(`select id from current_payout_reports where seller_id='${seller}'`);
  assert.notEqual(report,oldReport);
  assert.equal(sql(`select sum(refunded) from payout_report_items where report_version='${oldReport}'`),'0');
  assert.equal(sql(`select sum(refunded) from payout_report_items where report_version='${report}'`),'150000');
  await expect(await post(author,'/seller/payouts/reports/'+report,{decision:'accepted'}),303);
  const reserve={order:invoice,report:'Месячный отчёт НПД',request_id:randomUUID()};
  await expect(await post(owner,'/admin/payouts/reserve',reserve),400);
  for(const [order,operation] of [[card,'sale'],[card,'cloud:8765112'],[invoice,'sale'],[invoice,'bank:'+bankRefund.posting]]) {
    await expect(await post(owner,home+'/evidence',{order,operation,evidence:'Подтверждение '+order+'/'+operation}),303);
  }
  await expect(await post(owner,'/admin/payouts/reserve',reserve),303);
  assert.equal(sql(`select count(*)||':'||sum(amount) from payout_allocations where instruction_id='${reserve.request_id}'`),'2:722500');
  const instruction='/admin/payouts/'+reserve.request_id;
  const bankFile=await post(owner,instruction+'/export',{recipient_bik:bik,recipient_account:dst,bank_name:bank.name,correspondent:bank.correspondent});
  await expect(bankFile,200);
  assert.match(new TextDecoder('windows-1251').decode(await bankFile.body()),/Сумма=7225\.00/);
  const withdrawal=movement('npd-payout-debit','debit',722500,reserve.request_id,new Date(Date.now()-1000).toISOString());
  await expect(await owner.request.post(site+'/admin/payouts/statements',{headers:{Origin:site},maxRedirects:0,multipart:{
    statement:{name:'statement.json',mimeType:'application/json',buffer:Buffer.from(JSON.stringify({
      ...statement,reference:'npd-mixed-debit',as_of:new Date().toISOString(),closing_kopecks:1277500,movements:[withdrawal],
    }))}}}),303);
  const confirmation={kind:'executed',operation:withdrawal.operation,document:reserve.request_id,amount:'7225.00',
    source_bik:bik,source_account:src,recipient_bik:bik,recipient_account:dst,beneficiary:'',
    date:sql("select (now() at time zone 'Europe/Moscow')::date")};
  for(let n=0;n<2;n++)await expect(await post(owner,instruction+'/statement',confirmation),303);
  assert.equal(sql(`select state from payout_instruction_status where id='${reserve.request_id}'`),'executed');
  assert.equal(sql(`select count(*)||':'||sum(amount_kopecks) from ledger_entries
    where user_id='${seller}' and entry_type='payout_withdrawal'`),'2:-722500');
  const registry=await author.request.get(site+'/seller/payouts/npd');
  await expect(registry,200);
  assert.match(await registry.text(),/7707083893/);
  await owner.setViewportSize({width:390,height:844});await owner.goto(site+home);
  assert.equal(await owner.getByRole('heading',{name:'Реестр НПД',exact:true}).isVisible(),true);
  assert.equal(await owner.evaluate(()=>document.documentElement.scrollWidth <= innerWidth),true);
  await owner.setViewportSize({width:1280,height:800});
  await client.close();await author.close();
  console.log('PASS NPD credit and both refunds, signed fiscal receipt replay, original month, isolated CSV, approved report and one two-line payout confirmed twice without duplication');
}
