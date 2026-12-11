import assert from 'node:assert/strict';
import {createHash,randomBytes} from 'node:crypto';
import {setTimeout as delay} from 'node:timers/promises';

// Runs only inside the disposable check-admin-access fixture, with no external bots.
export async function checkCommunityRouting({owner,site,sql,post}) {
  const checkout = await owner.request.get(site+'/admin/payments');
  assert.equal(checkout.status(),200);
  assert.match(await checkout.text(),/Точка/);
  const preference = {revision:'0',primary:'tbank',cloudpayments_card:'on',tbank_sbp:'on'};
  assert.equal((await post(owner,'/admin/payments/acquiring',preference)).status(),303);
  assert.equal((await post(owner,'/admin/payments/acquiring',preference)).status(),409);
  assert.equal(sql("SELECT provider FROM acquiring_routes WHERE priority=1"),'tbank');
  assert.equal(sql("SELECT cards FROM acquiring_routes WHERE provider='cloudpayments'"),'t');
  const pages=await owner.request.get(site+'/admin/chat');
  assert.equal(pages.status(),200);assert.match(await pages.text(),/miropencart_chat/);
  const hook=site+'/webhooks/community/telegram';
  const secret=randomBytes(32).toString('hex'),hash=createHash('sha256').update(secret).digest('hex');
  sql(`INSERT INTO site_settings(key,value) VALUES('community_chat_enabled','true') ON CONFLICT(key) DO UPDATE SET value='true';
       UPDATE chat_bridge_channels SET enabled=true,group_id=-7,webhook_hash='${hash}',token_cipher=decode('00','hex') WHERE provider='telegram';`);
  const update={message:{from:{first_name:'Аня',is_bot:false},chat:{id:-7,type:'supergroup'},message_id:11,text:'Сообщение из группы'}};
  const send=(data,token)=>owner.request.post(hook,{data,headers:{'X-Telegram-Bot-Api-Secret-Token':token}});
  assert.equal((await send(update,'bad')).status(),403);
  const foreign=structuredClone(update);foreign.message.chat.id=-8;
  assert.equal((await send(foreign,secret)).status(),200);
  assert.equal(sql('SELECT count(*) FROM chat_bridge_inbox'),'0');
  await Promise.all([send(update,secret),send(update,secret)]);
  assert.equal(sql('SELECT count(*) FROM chat_bridge_inbox'),'1');
  for(let i=0;i<80 && sql("SELECT count(*) FROM homepage_chat_messages WHERE external_provider='telegram'")==='0';i++) await delay(250);
  assert.equal(sql("SELECT count(*) FROM homepage_chat_messages WHERE external_provider='telegram' AND user_id IS NULL"),'1');
  assert.equal(sql('SELECT count(*) FROM chat_bridge_outbox'),'0');
  const window=await owner.request.get(site+'/chat/window');
  assert((await window.json()).messages.some(m=>m.author==='Аня'&&m.body===update.message.text));
  sql("UPDATE chat_bridge_channels SET enabled=false WHERE provider='telegram'");
  sql(`UPDATE chat_bridge_channels SET enabled=true,group_id=-9,webhook_hash='${hash}',token_cipher=decode('00','hex') WHERE provider='max'`);
  const maxUpdate = {update_type:'message_created',message:{sender:{is_bot:false,name:'Вера'},recipient:{chat_id:-9,chat_type:'chat'},body:{mid:'one',text:'Вопрос из MAX'}}};
  const maxHook = site+'/webhooks/community/max';
  const options = {data:maxUpdate,headers:{'X-Max-Bot-Api-Secret':secret}};
  assert.equal((await owner.request.post(maxHook,options)).status(),200);
  assert.equal((await owner.request.post(maxHook,options)).status(),200);
  for(let i=0;i<80 && sql("SELECT count(*) FROM homepage_chat_messages WHERE external_provider='max'")==='0';i++) await delay(250);
  assert.equal(sql("SELECT count(*) FROM homepage_chat_messages WHERE external_provider='max' AND external_author='Вера'"),'1');
  assert.equal(sql('SELECT count(*) FROM chat_bridge_outbox'),'0');
  // Keep the entire outgoing fixture invisible to workers and external messengers.
  assert.equal(sql(`BEGIN;
    INSERT INTO homepage_chat_messages(user_id,body) SELECT id,'Проверка очереди' FROM users LIMIT 1;
    SELECT string_agg(provider||':'||state,',') FROM chat_bridge_outbox;
    UPDATE homepage_chat_messages SET is_deleted=true WHERE body='Проверка очереди';
    UPDATE homepage_chat_messages SET is_deleted=false WHERE body='Проверка очереди';
    SELECT state FROM chat_bridge_outbox;
    ROLLBACK;`),'max:queued\nskipped');
  sql("UPDATE chat_bridge_channels SET enabled=false WHERE provider='max'");
  console.log('PASS acquiring choices, Telegram and MAX group messages, duplicates, no echo, moderated deliveries stay cancelled');
}
