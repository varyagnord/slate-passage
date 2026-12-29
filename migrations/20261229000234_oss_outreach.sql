SET LOCAL lock_timeout='5s';
-- Preserve the delivery fence even when a listing is removed or transferred.
CREATE TABLE oss_first_delivery(
 repo_id text PRIMARY KEY, module_id uuid NOT NULL, started timestamptz NOT NULL DEFAULT now(),
 issue bigint, login text NOT NULL, version text NOT NULL, body text NOT NULL);
CREATE INDEX oss_first_time ON oss_first_delivery(started DESC);
CREATE TABLE oss_outreach(
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton),
 prefs jsonb NOT NULL DEFAULT '{"mode":"auto","warmup":10,"blocked":"","language":"auto","ai":true,"prompt":"Выбери язык по описанию проекта. Сформулируй краткое вежливое вступление к техническому отчёту от команды Мир OpenCart. Не рекламируй площадку и не делай выводов о причине сбоя.","telegram":true,"push":true,"stop":true,"track":true,"interval":6}',
 halted boolean NOT NULL DEFAULT false);
INSERT INTO oss_outreach DEFAULT VALUES;
UPDATE oss_watch_config SET settings=jsonb_set(settings,'{daily}','3'),revision=revision+1 WHERE settings->>'daily'='5';
-- RED writes failed runs into the candidate summary, never lab_results.
CREATE TABLE oss_red_failure(
 candidate uuid PRIMARY KEY REFERENCES release_candidates ON DELETE CASCADE,
 fingerprint jsonb NOT NULL, hits integer NOT NULL DEFAULT 1
);
CREATE VIEW oss_first_evidence AS
 SELECT w.module_id,jsonb_build_object('change',u.id,'version',u.version,'sha',u.commit_sha,
 'cms',l->>'cms','php',l->>'php','phase',l->>'phase','scenario',l->>'scenario','attempt',coalesce(f.hits,1)) evidence
 FROM oss_active_watch w JOIN oss_changes u USING(module_id)
 JOIN release_candidates c ON c.id=u.candidate AND c.module_id=w.module_id
 LEFT JOIN oss_red_failure f ON f.candidate=c.id
 CROSS JOIN LATERAL (SELECT c.report->'runs'-> -1 AS l) run
 WHERE w.upstream_provider='github' AND w.provider_id IS NOT NULL AND w.issue IS NULL
 AND NOT w.consent AND NOT w.refused AND w.policy<>'off'
 AND u.state='lab' AND u.base=w.upstream_commit_sha AND u.source=w.repo
 AND u.commit_sha=w.snapshot->>'sha' AND w.snapshot->>'moved' IS DISTINCT FROM w.snapshot->>'tag'
 AND c.state='failed' AND c.version=u.version AND c.previous_version=w.current_version
 AND c.revision=w.edit_revision AND c.seller_id=w.seller_id AND c.superseded_by IS NULL
 AND l->>'network_isolation'='loopback_only' AND l->'passed'='false'::jsonb
 AND l->>'phase' IN ('install','smoke','logs','uninstall') AND l->>'scenario' IN ('clean','upgrade')
 AND l->>'cms' ~ '^[0-9.]{3,24}$' AND l->>'php' ~ '^[0-9.]{3,16}$'
 AND u.created>now()-interval '14 days'
 AND EXISTS(SELECT FROM release_inputs i WHERE i.candidate_id=c.id AND i.sha=u.report->>'archive_sha');
CREATE FUNCTION oss_report_due() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE run jsonb:=NEW.report->'runs'-> -1;
BEGIN
 IF run->>'network_isolation'='loopback_only' AND EXISTS(SELECT FROM oss_changes WHERE candidate=NEW.id AND state='lab') THEN
   INSERT INTO oss_red_failure(candidate,fingerprint)
   VALUES(NEW.id,jsonb_build_array(run->>'cms',run->>'php',run->>'scenario',run->>'phase',run->>'reason'))
   ON CONFLICT(candidate) DO UPDATE SET fingerprint=excluded.fingerprint,
      hits=CASE WHEN oss_red_failure.fingerprint=excluded.fingerprint THEN oss_red_failure.hits+1 ELSE 1 END;
 END IF;
 UPDATE oss_watches w SET next_at=now(),requested=true
 WHERE w.module_id=NEW.module_id AND w.issue IS NULL AND NOT w.refused AND w.mode NOT IN ('manual','off')
 AND EXISTS(SELECT FROM oss_changes WHERE candidate=NEW.id AND state='lab');
 RETURN NEW;
END $$;
CREATE TRIGGER oss_report_due AFTER UPDATE OF state ON release_candidates
 FOR EACH ROW WHEN(NEW.state='failed' AND OLD.state='running' AND NEW.report->'runs'-> -1->>'passed'='false')
 EXECUTE FUNCTION oss_report_due();
