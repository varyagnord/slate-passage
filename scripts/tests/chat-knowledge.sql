-- Disposable fixture only.
\set ON_ERROR_STOP on
BEGIN;
DO $$
DECLARE
 member uuid:=uuidv7(); voter uuid:=uuidv7(); other_user uuid:=uuidv7();
 root uuid; r uuid; m2 uuid; queued_state text;
BEGIN
 IF current_database()<>'postgres' OR current_user<>'postgres'
 OR EXISTS(SELECT FROM chat_bridge_channels WHERE enabled) THEN RAISE EXCEPTION 'fixture required'; END IF;
 INSERT INTO users(id,username,display_name,ref_code,email_verified_at)
 SELECT x,'fixture_'||x,'Участник',x::text,now() FROM unnest(ARRAY[member,voter,other_user]) x;
 INSERT INTO homepage_chat_messages(user_id,body) VALUES(member,'Как обновить кеш темы?') RETURNING id INTO root;
 INSERT INTO homepage_chat_messages(user_id,body) VALUES(member,'Проверил в OpenCart 3') RETURNING id INTO m2;
 INSERT INTO chat_feedback VALUES(root,member,'👍'),(root,voter,'report');
 IF chat_score(member,90,1,5,3)<>0 THEN RAISE EXCEPTION 'self vote or report';END IF;
 INSERT INTO chat_feedback VALUES(root,voter,'👍'),(root,voter,'🔥'),(m2,voter,'💡');
 IF chat_score(member,90,1,5,3)<>1 THEN RAISE EXCEPTION 'duplicate voter';END IF;
 INSERT INTO chat_feedback VALUES(root,other_user,'👍');
 IF chat_score(member,90,2,5,3)<>4 THEN RAISE EXCEPTION 'voter weights';END IF;
 UPDATE users SET email_verified_at=NULL WHERE id=other_user;
 DELETE FROM chat_feedback WHERE msg=m2;
 INSERT INTO chat_ratings(msg,actor,rating) VALUES(root,voter,1);
 IF chat_score(member,90,1,5,3)<>6 THEN RAISE EXCEPTION 'helpful answer';END IF;
 UPDATE chat_ratings SET rating=-1 WHERE msg=root;
 IF chat_score(member,90,1,5,3)<>-2 THEN RAISE EXCEPTION 'penalty';END IF;
 INSERT INTO homepage_chat_messages(user_id,body,reply_id) VALUES(voter,'Обновите кеш в панели управления.',root) RETURNING id INTO r;
 INSERT INTO homepage_chat_messages(user_id,body,reply_id) VALUES(voter,'Затем обновите страницу.',root),(other_user,'Помогло!',root);
 IF (SELECT responders FROM chat_article_sources WHERE id=root) IS DISTINCT FROM 2::bigint THEN RAISE EXCEPTION 'unique replies';END IF;
 INSERT INTO chat_articles(root) VALUES(root) RETURNING state INTO queued_state;
 IF queued_state IS DISTINCT FROM 'queued' THEN RAISE EXCEPTION 'queued state';END IF;
 INSERT INTO chat_review(msg,reason,kind) VALUES(r,'check','hold');
 UPDATE homepage_chat_messages SET is_deleted=true WHERE user_id=voter AND id<>r;
 IF (SELECT responders FROM chat_article_sources WHERE id=root) IS DISTINCT FROM 1::bigint THEN RAISE EXCEPTION 'unsafe reply';END IF;
 UPDATE homepage_chat_messages SET is_deleted=true WHERE id=root;
 IF EXISTS(SELECT FROM chat_article_sources WHERE id=root) OR chat_score(member,90,1,5,3)<>-3 THEN RAISE EXCEPTION 'hidden';END IF;
 UPDATE homepage_chat_messages SET created_at=now()-interval '100 days' WHERE id=root;
 IF chat_score(member,90,1,5,3)<>0 THEN RAISE EXCEPTION 'window';END IF;
END $$;
ROLLBACK;
