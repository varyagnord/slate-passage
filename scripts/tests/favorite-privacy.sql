-- Isolated migrated fixture. User must have no direct contact channels.
\set ON_ERROR_STOP on
BEGIN;
DO $$
DECLARE
 u uuid; m uuid; g uuid;
BEGIN
 INSERT INTO users(username,display_name,ref_code) VALUES ('private_fixture','Private','zzpriv08') RETURNING id INTO u;
 SELECT id INTO STRICT m FROM modules WHERE status='published' LIMIT 1;
 INSERT INTO customer_favorites(user_id,module_id,price,version,note) VALUES(u,m,100,'1','private');
 INSERT INTO favorite_collections(user_id,title,share_key) VALUES(u,'private',gen_random_uuid()) RETURNING id INTO g;
 INSERT INTO favorite_members VALUES(u,g,m);
 INSERT INTO reading_list VALUES(u,'/blog/test','private',now());
 UPDATE users SET is_anonymized=true WHERE id=u;
 IF EXISTS(SELECT FROM favorite_collections WHERE user_id=u)
    OR EXISTS(SELECT FROM customer_favorites WHERE user_id=u)
    OR EXISTS(SELECT FROM favorite_members WHERE user_id=u)
    OR EXISTS(SELECT FROM reading_list WHERE user_id=u)
 THEN RAISE EXCEPTION 'personal records remain'; END IF;
END $$;
ROLLBACK;
