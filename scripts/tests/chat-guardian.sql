-- Run only against the isolated migrated QA database.
BEGIN;
DO $$
DECLARE
 guest uuid := gen_random_uuid();
 mid uuid;
 reply uuid;
BEGIN
 UPDATE chat_bridge_channels SET enabled=true,group_id=1,token_cipher='fixture'::bytea,webhook_hash='fixture';
 INSERT INTO users(id,username,display_name,ref_code)
 VALUES(guest,'guest_'||guest,'Гость',guest::text);
 INSERT INTO homepage_chat_messages(user_id,body,is_deleted)
 VALUES(guest,'На проверке',true) RETURNING id INTO mid;
 IF EXISTS(SELECT FROM chat_bridge_outbox WHERE message_id=mid)
 THEN RAISE EXCEPTION 'Quarantine reached a bridge'; END IF;
 IF NOT EXISTS(SELECT FROM chat_public WHERE id=mid AND badge='Гость' AND nickname=chat_alias(guest))
 THEN RAISE EXCEPTION 'Alias mismatch'; END IF;
 INSERT INTO homepage_chat_messages(external_provider,external_author,external_group,external_message,body)
 VALUES('telegram','Автор',1,guest::text,'Привет') RETURNING id INTO reply;
 IF (SELECT count(*) FROM chat_bridge_outbox WHERE message_id=reply AND provider='max')<>1
 OR EXISTS(SELECT FROM chat_bridge_outbox WHERE message_id=reply AND provider='telegram')
 THEN RAISE EXCEPTION 'Invalid fanout'; END IF;
 INSERT INTO chat_review(msg,reason,kind) VALUES(mid,'review','hold');
 UPDATE homepage_chat_messages SET is_deleted=true WHERE id=mid;
 IF EXISTS(SELECT FROM chat_review WHERE msg=mid)
 THEN RAISE EXCEPTION 'Queue survived hide'; END IF;
 INSERT INTO homepage_chat_messages(guardian,body,reply_id)
 VALUES(true,'Ответ',mid) RETURNING id INTO reply;
 IF NOT EXISTS(SELECT FROM chat_public WHERE id=reply AND badge='ИИ-модератор')
 THEN RAISE EXCEPTION 'Missing AI attribution'; END IF;
 BEGIN
  INSERT INTO homepage_chat_messages(guardian,body,reply_id) VALUES(true,'Дубль',mid);
  RAISE EXCEPTION 'Duplicate reply';
 EXCEPTION WHEN unique_violation THEN NULL;
 END;
 BEGIN
  INSERT INTO homepage_chat_messages(guardian,body,user_id) VALUES(true,'Подмена',guest);
  RAISE EXCEPTION 'User impersonated bot';
 EXCEPTION WHEN check_violation THEN NULL;
 END;
END $$;
ROLLBACK;
