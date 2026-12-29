-- A daily slot survives deletion/unpublishing of the article. No re-post on restart.
ALTER TABLE newsroom_runs ADD COLUMN news_slug text,
  ADD COLUMN attempt smallint NOT NULL DEFAULT 1 CHECK (attempt BETWEEN 1 AND 3);
DROP INDEX newsroom_one_day;
CREATE UNIQUE INDEX newsroom_one_day_attempt ON newsroom_runs(day,attempt) WHERE mode='daily';
CREATE UNIQUE INDEX newsroom_one_publication ON newsroom_runs(day) WHERE news_slug IS NOT NULL;
