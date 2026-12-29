-- Isolated fixture, no external calls or committed publication.
BEGIN;
DO $$
DECLARE u uuid; d date := DATE '2040-02-01';
BEGIN
 SELECT id INTO STRICT u FROM users WHERE role_code='superadmin' LIMIT 1;
 INSERT INTO newsroom_runs(owner_id,revision,mode,status,day) VALUES (u,1,'daily','failed',d);
 INSERT INTO newsroom_runs(owner_id,revision,mode,status,day,attempt,news_slug)
 VALUES (u,1,'daily','done',d,2,'daily-2040-02-01');
 BEGIN
  INSERT INTO newsroom_runs(owner_id,revision,mode,status,day,attempt,news_slug)
  VALUES (u,1,'daily','done',d,3,'duplicate');
  RAISE EXCEPTION 'duplicate publication allowed';
 EXCEPTION WHEN unique_violation THEN NULL;
 END;
 BEGIN
  INSERT INTO newsroom_runs(owner_id,revision,mode,status,day,attempt)
  VALUES (u,1,'daily','failed',d,4);
  RAISE EXCEPTION 'fourth attempt allowed';
 EXCEPTION WHEN check_violation THEN NULL;
 END;
END $$;
ROLLBACK;
