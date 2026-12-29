SET LOCAL lock_timeout='5s';
CREATE TABLE oss_watch_config(
 singleton boolean PRIMARY KEY DEFAULT true CHECK(singleton), revision bigint NOT NULL DEFAULT 1,
 settings jsonb NOT NULL DEFAULT '{"mode":"review","contact":"draft","hours":24,"active":6,"quiet":168,"dormant":720,"control":168,"limit":24,"expanded":128,"trust":3,"ai":false,"prompt":"Опиши изменения для владельца магазина, требования, риски и шаги обновления. Не выдумывай функции.","message":"Hello! We tested {module} {version} in an isolated OpenCart environment and credited your repository. Results and instructions: {url}. You can request corrections, take over the listing or request removal there. Thank you for your work! — Мир OpenCart","notify":true,"daily":5,"paused":false}'
);
INSERT INTO oss_watch_config DEFAULT VALUES;
CREATE TABLE oss_watches(
 module_id uuid PRIMARY KEY REFERENCES module_oss_origins ON DELETE CASCADE,
 repo text NOT NULL, provider_id text, revision bigint NOT NULL DEFAULT 1,
 mode text NOT NULL DEFAULT 'inherit' CHECK(mode IN ('inherit','manual','watch','prepare','review','auto','off')),
 trusted boolean NOT NULL DEFAULT false, consent boolean NOT NULL DEFAULT false, refused boolean NOT NULL DEFAULT false,
 next_at timestamptz NOT NULL DEFAULT now(), checked timestamptz, requested boolean DEFAULT false NOT NULL,
 lease uuid, until_at timestamptz, failures integer NOT NULL DEFAULT 0, snapshot jsonb NOT NULL DEFAULT '{}',
 result text NOT NULL DEFAULT 'Ожидает первой проверки', hook_at timestamptz, message text NOT NULL DEFAULT '',
 contact text NOT NULL DEFAULT 'draft', issue bigint, replies integer NOT NULL DEFAULT 0, issue_state text,
 sent_at timestamptz, CONSTRAINT oss_contact_state CHECK(contact IN ('queued','draft','sending','uncertain','sent'))
);
CREATE INDEX oss_watches_due ON oss_watches(next_at,module_id) WHERE mode<>'off';
CREATE UNIQUE INDEX oss_watches_source ON oss_watches(lower(repo));
CREATE TABLE oss_changes(
 id uuid PRIMARY KEY DEFAULT uuidv7(), module_id uuid NOT NULL REFERENCES oss_watches ON DELETE CASCADE,
 source text NOT NULL, base text NOT NULL, version text NOT NULL, commit_sha text NOT NULL,
 digest text NOT NULL, report jsonb NOT NULL, candidate uuid UNIQUE REFERENCES release_candidates,
 state text NOT NULL DEFAULT 'found', created timestamptz NOT NULL DEFAULT now(), published timestamptz,
 UNIQUE(module_id,version,commit_sha,digest)
);
CREATE INDEX oss_changes_history ON oss_changes(module_id, created DESC);
CREATE INDEX oss_changes_approved ON oss_changes(module_id) WHERE state='published';
CREATE INDEX oss_changes_open ON oss_changes(created) WHERE state='lab';
CREATE TABLE oss_events(id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,module_id uuid REFERENCES oss_watches ON DELETE CASCADE,
 at timestamptz NOT NULL DEFAULT now(), note text NOT NULL);
CREATE INDEX oss_events_expiry ON oss_events(at);
CREATE INDEX oss_events_recent ON oss_events(module_id,id DESC);
CREATE TABLE oss_hook_events(module_id uuid REFERENCES oss_watches ON DELETE CASCADE,digest bytea,created timestamptz DEFAULT now(),PRIMARY KEY(module_id,digest));
CREATE INDEX oss_hook_expiry ON oss_hook_events(created);
CREATE TABLE oss_follow(module_id uuid REFERENCES oss_watches ON DELETE CASCADE,user_id uuid REFERENCES users ON DELETE CASCADE,
 since_version text NOT NULL,PRIMARY KEY(module_id,user_id));
CREATE INDEX oss_follow_owner ON oss_follow(user_id);
CREATE FUNCTION oss_watch_attach() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 INSERT INTO oss_watches(module_id,repo) VALUES(NEW.module_id,NEW.upstream_repo_url);
 RETURN NEW;
END $$;
CREATE TRIGGER oss_watch_attach AFTER INSERT ON module_oss_origins FOR EACH ROW EXECUTE FUNCTION oss_watch_attach();
INSERT INTO oss_watches(module_id,repo) SELECT module_id,upstream_repo_url FROM module_oss_origins;
CREATE FUNCTION oss_stop_watch() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 UPDATE oss_watches SET mode='off',trusted=false,consent=false,lease=NULL,until_at=NULL,
 revision=revision+1,requested=false,contact=CASE WHEN contact IN ('queued','sending') THEN 'uncertain' ELSE contact END WHERE module_id=NEW.id;
 DELETE FROM oss_follow WHERE module_id=NEW.id;
 RETURN NEW;
END $$;
CREATE TRIGGER oss_stop_watch AFTER UPDATE OF status,origin_kind,seller_id ON modules
FOR EACH ROW WHEN(OLD.origin_kind='curated_oss' AND (NEW.origin_kind<>'curated_oss' OR NEW.status<>'published' OR NEW.seller_id<>OLD.seller_id))
EXECUTE FUNCTION oss_stop_watch();
CREATE VIEW oss_active_watch AS SELECT w.*,m.title,m.slug,m.current_version,m.edit_revision,m.seller_id,
 o.upstream_commit_sha,o.spdx_license,o.tested_candidate,o.upstream_provider,o.upstream_author,
 g.settings,g.revision AS config_rev, CASE WHEN w.mode='inherit' THEN g.settings->>'mode' ELSE w.mode END AS policy
 FROM oss_watches w JOIN module_oss_origins o USING(module_id) JOIN modules m ON m.id=w.module_id CROSS JOIN oss_watch_config g
 WHERE m.status='published' AND m.origin_kind='curated_oss' AND m.is_free AND m.price_kopecks=0 AND o.upstream_repo_url=w.repo
 AND EXISTS(SELECT FROM users WHERE id=m.seller_id AND is_seller AND seller_status='approved' AND NOT is_anonymized AND seller_trust_tier NOT IN ('probation','suspended'))
 AND NOT EXISTS(SELECT FROM oss_repo_blocklist b WHERE lower(b.upstream_repo_url)=lower(w.repo))
 AND NOT EXISTS(SELECT FROM oss_claim_requests q WHERE q.module_id=w.module_id AND q.status='pending');
CREATE VIEW oss_ready_updates AS
SELECT u.id, w.module_id, u.version, u.commit_sha, c.id AS cid, w.seller_id,
 w.slug,w.title,w.repo,w.revision,w.config_rev,w.settings,
 (w.policy='auto' AND w.trusted AND w.consent AND NOT w.refused AND u.report->>'safe'='true'
 AND u.report->>'patch'='true' AND w.snapshot->>'kind'='release'
 AND EXISTS(SELECT FROM oss_changes b WHERE b.candidate=w.tested_candidate AND b.state='published'
            AND b.commit_sha=u.base AND b.report->>'tree'=u.report->>'baseline')
 AND (SELECT count(*) FROM oss_changes p WHERE p.module_id=u.module_id AND p.state='published') >= (w.settings->>'trust')::int
 AND NOT EXISTS(SELECT FROM modules m JOIN categories cat ON cat.id=m.category_id WHERE m.id=w.module_id AND cat.slug IN ('payments-54fz','auth-security'))
 AND lower(w.title||' '||w.repo) !~ '(auth|bank|login|pay|card|оплат|банк|вход|касс|эквайр|авторизац)') automatic
FROM oss_changes u JOIN oss_active_watch w USING(module_id)
JOIN release_candidates c ON c.id=u.candidate AND c.module_id=w.module_id AND c.seller_id=w.seller_id
WHERE release_lab_mode(w.module_id) NOT IN ('pause','off') AND u.state='lab' AND c.state='approved' AND c.version=u.version AND c.previous_version=w.current_version
AND c.revision=w.edit_revision AND c.superseded_by IS NULL AND u.base=w.upstream_commit_sha
AND w.lease IS NULL AND w.policy NOT IN ('off','watch') AND NOT (w.settings->>'paused')::boolean
AND NOT w.requested AND w.snapshot->>'sha'=u.commit_sha AND u.source=w.repo AND w.snapshot->>'moved' IS DISTINCT FROM w.snapshot->>'tag'
AND w.checked>now()-interval '48 hours' AND w.failures=0 AND c.id IN (SELECT id FROM cleared_release_candidates)
AND lab_matrix_ok(c.id) AND EXISTS(SELECT FROM lab_screens WHERE candidate_id=c.id AND octet_length(png)>0)
AND NOT EXISTS(SELECT FROM lab_results WHERE candidate_id=c.id AND (details->>'passed' IS DISTINCT FROM 'true' OR network_isolation IS DISTINCT FROM 'loopback_only'))
AND NOT EXISTS(SELECT FROM module_vcs_sync WHERE module_id=w.module_id)
AND NOT EXISTS(SELECT FROM module_releases WHERE module_id=w.module_id AND version=u.version)
AND NOT EXISTS(SELECT FROM release_candidates rc WHERE rc.module_id=w.module_id AND rc.id<>c.id AND rc.state IN ('queued','running','review','approved'))
AND (SELECT count(*) FROM release_inputs WHERE candidate_id=c.id)=1
AND EXISTS(SELECT FROM release_inputs WHERE candidate_id=c.id AND content IS NOT NULL AND sha=u.report->>'archive_sha');
CREATE FUNCTION settings_message(mid uuid) RETURNS text LANGUAGE sql STABLE AS $$
 SELECT replace(replace(replace(settings->>'message','{module}',title),'{version}',current_version),'{url}','https://miropencart.ru/module/'||slug||'#oss-report')
 FROM modules CROSS JOIN oss_watch_config WHERE id=mid
$$;

-- Cancel only our own staged packages in the same transaction as a verified
-- transfer/hide. A pending claim freezes the watch but cannot discard work.
CREATE FUNCTION oss_cancel_on_claim() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
 PERFORM id FROM modules WHERE id=NEW.module_id FOR UPDATE;
 PERFORM module_id FROM oss_watches WHERE module_id=NEW.module_id FOR UPDATE;
 UPDATE release_candidates c SET state='reverted',claim=NULL,lease_until=NULL
 FROM oss_changes u WHERE u.module_id=NEW.module_id AND u.candidate=c.id AND u.state='lab'
 AND c.module_id=NEW.module_id AND c.state IN ('queued','running','review','approved','failed');
 UPDATE oss_changes SET state='skipped' WHERE module_id=NEW.module_id AND state IN ('review','lab','found');
 RETURN NEW;
END $$;
CREATE TRIGGER oss_cancel_on_claim AFTER UPDATE OF status ON oss_claim_requests
 FOR EACH ROW WHEN(OLD.status='pending' AND NEW.status IN ('approved_transferred','approved_hidden'))
 EXECUTE FUNCTION oss_cancel_on_claim();
