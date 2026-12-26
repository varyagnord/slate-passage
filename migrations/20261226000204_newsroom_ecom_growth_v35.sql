-- Patch v35: Russian e-commerce & OpenCart newsroom growth, weekly digest mode, curated RU e-com sources.
SET LOCAL lock_timeout = '3s';

-- 1) Expand newsroom_runs.mode CHECK constraint to support weekly 'digest' synthesis
DO $$
DECLARE
    con_name text;
BEGIN
    SELECT c.conname INTO con_name
    FROM pg_constraint c
    JOIN pg_class t ON t.oid = c.conrelid
    WHERE t.relname = 'newsroom_runs'
      AND c.contype = 'c'
      AND pg_get_constraintdef(c.oid) ILIKE '%mode%'
    LIMIT 1;
    IF con_name IS NOT NULL THEN
        EXECUTE format('ALTER TABLE newsroom_runs DROP CONSTRAINT %I', con_name);
    END IF;
    ALTER TABLE newsroom_runs
        ADD CONSTRAINT newsroom_runs_mode_check
        CHECK (mode IN ('daily', 'preview', 'draft', 'digest'));
END $$;

-- Ensure at most one automatic weekly digest per ISO week (Monday-Sunday)
CREATE UNIQUE INDEX IF NOT EXISTS newsroom_one_week
    ON newsroom_runs ((day - (EXTRACT(ISODOW FROM day)::int - 1)))
    WHERE mode = 'digest' AND status <> 'failed';

-- 2) Idempotently merge curated Russian e-commerce & OpenCart sources into newsroom.config
--    Preserves all owner-customized rules, feeds, and editorial instructions without overwriting them.
DO $$
DECLARE
    cur_cfg jsonb;
    cur_rules text;
    cur_feeds text;
    cur_query text;
    rule_line text;
    feed_line text;
    extra_rules text[] := ARRAY[
        'github.com/ocStore/ocStore',
        'habr.com/ru',
        'oborot.ru',
        'e-pepper.ru',
        'new-retail.ru',
        'www.retail.ru',
        'retail.ru',
        'vc.ru',
        'datainsight.ru',
        'xn--80ajghhoc2aj1c8b.xn--p1ai',
        'yookassa.ru',
        'www.cdek.ru',
        'cdek.ru',
        'shopolog.ru',
        't-j.ru'
    ];
    extra_feeds text[] := ARRAY[
        'https://github.com/ocStore/ocStore/releases.atom',
        'https://habr.com/ru/rss/hubs/e_commerce/articles/all/?fl=ru',
        'https://oborot.ru/rss/',
        'https://e-pepper.ru/feed/',
        'https://new-retail.ru/rss/',
        'https://www.retail.ru/rss/news/'
    ];
    rules_arr text[];
    feeds_arr text[];
BEGIN
    SELECT config INTO cur_cfg FROM newsroom WHERE singleton = true FOR UPDATE;
    IF cur_cfg IS NULL THEN
        RETURN;
    END IF;

    cur_rules := coalesce(cur_cfg->>'rules', '');
    cur_feeds := coalesce(cur_cfg->>'feeds', '');
    cur_query := coalesce(cur_cfg->>'query', '');

    SELECT coalesce(array_agg(tok), ARRAY[]::text[])
      INTO rules_arr
      FROM regexp_split_to_table(trim(cur_rules), E'\\s+') AS tok
     WHERE tok <> '';

    FOREACH rule_line IN ARRAY extra_rules LOOP
        IF NOT (rule_line = ANY(rules_arr)) AND coalesce(array_length(rules_arr, 1), 0) < 60 THEN
            rules_arr := array_append(rules_arr, rule_line);
        END IF;
    END LOOP;

    SELECT coalesce(array_agg(tok), ARRAY[]::text[])
      INTO feeds_arr
      FROM regexp_split_to_table(trim(cur_feeds), E'\\s+') AS tok
     WHERE tok <> '';

    FOREACH feed_line IN ARRAY extra_feeds LOOP
        IF NOT (feed_line = ANY(feeds_arr)) AND coalesce(array_length(feeds_arr, 1), 0) < 20 THEN
            feeds_arr := array_append(feeds_arr, feed_line);
        END IF;
    END LOOP;

    IF cur_query = '' OR cur_query = 'OpenCart ocStore новости релизы PHP совместимость интернет-магазинов' THEN
        cur_query := 'OpenCart ocStore интернет-магазины Россия e-commerce маркировка Честный ЗНАК онлайн-кассы 54-ФЗ доставка маркетплейсы PHP';
    END IF;

    cur_cfg := jsonb_set(cur_cfg, '{rules}', to_jsonb(array_to_string(rules_arr, E'\n')), true);
    cur_cfg := jsonb_set(cur_cfg, '{feeds}', to_jsonb(array_to_string(feeds_arr, E'\n')), true);
    cur_cfg := jsonb_set(cur_cfg, '{query}', to_jsonb(cur_query), true);

    IF NOT (cur_cfg ? 'digest_weekly') THEN
        cur_cfg := jsonb_set(cur_cfg, '{digest_weekly}', 'true'::jsonb, true);
    END IF;
    IF NOT (cur_cfg ? 'digest_weekday') THEN
        cur_cfg := jsonb_set(cur_cfg, '{digest_weekday}', '5'::jsonb, true);
    END IF;

    UPDATE newsroom
       SET config = cur_cfg,
           revision = revision + 1
     WHERE singleton = true;
END $$;
