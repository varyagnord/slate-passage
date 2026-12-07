CREATE TABLE catalog_search_lexemes (value text PRIMARY KEY);
CREATE INDEX catalog_search_lexemes_trgm ON catalog_search_lexemes USING gist(value gist_trgm_ops(siglen=32));

CREATE FUNCTION catalog_search_lexeme_sync() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO catalog_search_lexemes(value)
    SELECT DISTINCT word FROM unnest(string_to_array(NEW.fuzzy_key,' ')) word
    WHERE length(word) BETWEEN 3 AND 40 AND word ~ '^[[:alpha:]]+$'
    ORDER BY word
    ON CONFLICT DO NOTHING;
    RETURN NULL;
END
$$;
CREATE TRIGGER catalog_search_lexemes_add AFTER INSERT ON catalog_search_entries
FOR EACH ROW EXECUTE FUNCTION catalog_search_lexeme_sync();

INSERT INTO catalog_search_lexemes(value)
SELECT DISTINCT word FROM catalog_search_entries e CROSS JOIN LATERAL unnest(string_to_array(e.fuzzy_key,' ')) word
WHERE length(word) BETWEEN 3 AND 40 AND word ~ '^[[:alpha:]]+$';

CREATE OR REPLACE FUNCTION catalog_search_matches(
    terms text[], locale text, wanted_build text, wanted_php text, free_only boolean, result_limit integer
) RETURNS TABLE(module_id uuid, rank real) LANGUAGE sql STABLE PARALLEL SAFE
SET pg_trgm.word_similarity_threshold = 0.30 SET jit = off AS $$
    WITH inputs AS MATERIALIZED (
        SELECT catalog_search_text(term) AS term, min(position)::real - 1 AS penalty
        FROM unnest(terms) WITH ORDINALITY AS item(term,position)
        WHERE catalog_search_text(term) <> ''
        GROUP BY catalog_search_text(term)
    ), queries AS MATERIALIZED (
        SELECT i.*, plainto_tsquery('simple', term) AS needle,
          (SELECT part FROM unnest(string_to_array(i.term,' ')) part ORDER BY length(part) DESC,part LIMIT 1) AS seed
        FROM inputs i
    ), ranked AS (
        SELECT hit.module_id,hit.score - q.penalty * 2 AS score
        FROM queries q CROSS JOIN LATERAL (
            SELECT e.module_id,
                   (CASE WHEN e.title_key=q.term OR e.slug_key=q.term THEN 100 ELSE 85 END
                    + (e.lang=locale)::int)::real AS score
            FROM (
                (SELECT entry.module_id,entry.lang,entry.title_key,entry.slug_key
                 FROM catalog_search_entries entry WHERE entry.title_key=q.term LIMIT result_limit * 8)
                UNION ALL
                (SELECT entry.module_id,entry.lang,entry.title_key,entry.slug_key
                 FROM catalog_search_entries entry WHERE entry.slug_key=q.term LIMIT result_limit * 8)
                UNION ALL
                (SELECT entry.module_id,entry.lang,entry.title_key,entry.slug_key
                 FROM catalog_search_entries entry
                 WHERE entry.title_key ~>=~ q.term AND entry.title_key ~<~ (q.term || chr(1114111))
                 LIMIT result_limit * 12)
                UNION ALL
                (SELECT entry.module_id,entry.lang,entry.title_key,entry.slug_key
                 FROM catalog_search_entries entry
                 WHERE entry.slug_key ~>=~ q.term AND entry.slug_key ~<~ (q.term || chr(1114111))
                 LIMIT result_limit * 12)
            ) e
        ) hit
        UNION ALL
        SELECT hit.module_id,hit.score - q.penalty * 2
        FROM queries q CROSS JOIN LATERAL (
            SELECT e.module_id, 65 + 10 * ts_rank_cd(e.document,q.needle) + (e.lang=locale)::int AS score
            FROM (
                SELECT entry.module_id,entry.lang,entry.document
                FROM catalog_search_entries entry WHERE length(q.term)>=3 AND entry.document @@ q.needle
                LIMIT result_limit * 16
            ) e
        ) hit
        UNION ALL
        SELECT hit.module_id,hit.score - q.penalty * 2
        FROM queries q CROSS JOIN LATERAL (
            SELECT e.module_id,
                   35 + 17 * word_similarity(q.seed,word.value)
                    + 4 * word_similarity(word.value,e.title_key)
                    + (e.lang=locale)::int AS score
            FROM (
                SELECT lexeme.value FROM catalog_search_lexemes lexeme
                WHERE length(q.seed)>=3 AND lexeme.value %> q.seed
                  AND (length(q.seed)>=4 OR word_similarity(q.seed,lexeme.value)>=0.5)
                ORDER BY lexeme.value <->> q.seed LIMIT 6
            ) word CROSS JOIN LATERAL (
                SELECT entry.module_id,entry.lang,entry.title_key
                FROM catalog_search_entries entry
                WHERE entry.document @@ plainto_tsquery('simple',word.value)
                LIMIT result_limit * 3
            ) e
        ) hit
    )
    SELECT ranked.module_id, max(ranked.score)
    FROM ranked JOIN modules m ON m.id=ranked.module_id AND m.status='published'
    WHERE (wanted_build IS NULL OR wanted_build=ANY(m.compatible_builds))
      AND (wanted_php IS NULL OR wanted_php=ANY(m.compatible_php)) AND (NOT free_only OR m.is_free)
    GROUP BY ranked.module_id ORDER BY max(ranked.score) DESC,ranked.module_id
    LIMIT result_limit
$$;
