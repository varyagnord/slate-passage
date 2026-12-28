SET LOCAL lock_timeout='4s';
ALTER TABLE oss_autopilot_runs ADD COLUMN scheduled boolean NOT NULL DEFAULT false;
UPDATE oss_autopilot_runs SET scheduled=true WHERE skip_reason LIKE 'Запуск · по расписанию%';
ALTER TABLE oss_autopilot_drafts ADD COLUMN scheduled boolean NOT NULL DEFAULT false;
UPDATE oss_autopilot_drafts d SET scheduled=true FROM oss_autopilot_runs r WHERE r.scheduled AND d.id=r.draft_id;

-- One record per project. A change to the project or the quality policy invalidates automatic decisions.
CREATE TABLE oss_review_notes (
 url text PRIMARY KEY, title text NOT NULL, license text NOT NULL, topic text NOT NULL,
 summary text NOT NULL, description_ru text NOT NULL DEFAULT '', reason text NOT NULL,
 revision text NOT NULL, checked_at timestamptz NOT NULL DEFAULT now(),
 attempted_at timestamptz
);
CREATE INDEX oss_review_history ON oss_review_notes(checked_at DESC,url) WHERE reason<>'';
CREATE INDEX oss_review_pending ON oss_review_notes(checked_at DESC) WHERE description_ru='' AND summary<>'';
CREATE INDEX oss_review_blocks ON oss_repo_blocklist(created_at DESC);
CREATE INDEX oss_draft_url_ci ON oss_autopilot_drafts(lower(upstream_repo_url));
INSERT INTO oss_review_notes(url,title,license,topic,summary,reason,revision)
 SELECT DISTINCT ON (lower(upstream_repo_url)) lower(upstream_repo_url),title,spdx_license,demand_topic,left(summary,400),'',''
 FROM oss_autopilot_drafts ORDER BY lower(upstream_repo_url),created_at DESC;
