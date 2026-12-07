CREATE FUNCTION catalog_search_text(value text) RETURNS text
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT trim(regexp_replace(
        regexp_replace(replace(lower(normalize(value, NFKC)), 'ё', 'е'),
            '(тинькофф|t[[:space:]‐‑–-]*bank|т[[:space:]‐‑–-]*банк)', 'тбанк', 'g'),
        '[^[:alnum:]]+', ' ', 'g'))
$$;

CREATE FUNCTION catalog_search_document(lang text, title text, summary text) RETURNS tsvector
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT setweight(to_tsvector('simple', catalog_search_text(title)), 'A')
        || setweight(to_tsvector(CASE lang WHEN 'ru' THEN 'russian'::regconfig
            WHEN 'en' THEN 'english'::regconfig ELSE 'simple'::regconfig END, catalog_search_text(summary)), 'B')
        || setweight(to_tsvector('simple', catalog_search_text(summary)), 'C')
$$;

CREATE TABLE catalog_search_entries (
    module_id uuid NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    lang text NOT NULL,
    title_key text NOT NULL,
    slug_key text NOT NULL,
    document tsvector NOT NULL,
    fuzzy_key text NOT NULL,
    PRIMARY KEY (module_id, lang)
);

CREATE INDEX catalog_search_prefix ON catalog_search_entries (title_key text_pattern_ops);
CREATE INDEX catalog_search_slug ON catalog_search_entries (slug_key text_pattern_ops);
CREATE INDEX catalog_search_document_idx ON catalog_search_entries USING gin(document);
CREATE INDEX catalog_search_typos ON catalog_search_entries USING gist(fuzzy_key gist_trgm_ops(siglen=32));

CREATE FUNCTION catalog_search_refresh(target uuid) RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM catalog_search_entries WHERE module_id=target;
    INSERT INTO catalog_search_entries(module_id,lang,title_key,slug_key,document,fuzzy_key)
    SELECT m.id, m.source_lang, catalog_search_text(m.title), catalog_search_text(m.slug),
           catalog_search_document(m.source_lang,m.title || ' ' || m.slug,m.short_summary),
           catalog_search_text(m.title || ' ' || m.short_summary || ' ' || m.slug)
    FROM modules m WHERE m.id=target AND m.status='published'
    UNION ALL
    SELECT m.id, t.lang, catalog_search_text(t.title), catalog_search_text(m.slug),
           catalog_search_document(t.lang,t.title || ' ' || m.slug,t.short_summary),
           catalog_search_text(t.title || ' ' || t.short_summary || ' ' || m.slug)
    FROM modules m JOIN module_translations t ON t.module_id=m.id AND t.lang<>m.source_lang
    WHERE m.id=target AND m.status='published';
END
$$;

CREATE FUNCTION catalog_search_sync() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_TABLE_NAME = 'modules' THEN
        PERFORM catalog_search_refresh(NEW.id);
    ELSE
        -- Serialize refreshes from translated and source edits.
        PERFORM id FROM modules WHERE id=COALESCE(NEW.module_id,OLD.module_id) FOR NO KEY UPDATE;
        PERFORM catalog_search_refresh(COALESCE(NEW.module_id,OLD.module_id));
    END IF;
    RETURN NULL;
END
$$;

CREATE TRIGGER catalog_search_module AFTER INSERT OR UPDATE OF title, slug, short_summary, status, source_lang ON modules
FOR EACH ROW EXECUTE FUNCTION catalog_search_sync();
CREATE TRIGGER catalog_search_translation AFTER INSERT OR UPDATE OF title, short_summary OR DELETE ON module_translations
FOR EACH ROW EXECUTE FUNCTION catalog_search_sync();

INSERT INTO catalog_search_entries(module_id,lang,title_key,slug_key,document,fuzzy_key)
SELECT id,source_lang,catalog_search_text(title),catalog_search_text(slug),
       catalog_search_document(source_lang,title || ' ' || slug,short_summary),
       catalog_search_text(title || ' ' || short_summary || ' ' || slug)
FROM modules WHERE status='published'
UNION ALL
SELECT m.id,t.lang,catalog_search_text(t.title),catalog_search_text(m.slug),
       catalog_search_document(t.lang,t.title || ' ' || m.slug,t.short_summary),
           catalog_search_text(t.title || ' ' || t.short_summary || ' ' || m.slug)
FROM modules m JOIN module_translations t ON t.module_id=m.id AND t.lang<>m.source_lang
WHERE m.status='published';

CREATE FUNCTION catalog_search_matches(
    terms text[], locale text, wanted_build text, wanted_php text, free_only boolean, result_limit integer
) RETURNS TABLE(module_id uuid, rank real) LANGUAGE sql STABLE PARALLEL SAFE
SET pg_trgm.word_similarity_threshold = 0.30 AS $$
    WITH inputs AS MATERIALIZED (
        SELECT catalog_search_text(term) AS term, min(position)::real - 1 AS penalty
        FROM unnest(terms) WITH ORDINALITY AS item(term,position)
        WHERE catalog_search_text(term) <> ''
        GROUP BY catalog_search_text(term)
    ), queries AS (
        SELECT *, plainto_tsquery('simple', term)
            || plainto_tsquery(CASE locale WHEN 'ru' THEN 'russian'::regconfig
                    WHEN 'en' THEN 'english'::regconfig ELSE 'simple'::regconfig END, term) AS needle
        FROM inputs
    ), ranked AS (
        SELECT hit.module_id,hit.score - q.penalty * 2 AS score
        FROM queries q CROSS JOIN LATERAL (
            SELECT e.module_id,
                   (CASE WHEN e.title_key=q.term OR e.slug_key=q.term THEN 100 ELSE 85 END
                    + (e.lang=locale)::int)::real AS score
            FROM catalog_search_entries e JOIN modules m ON m.id=e.module_id
            WHERE (e.title_key LIKE q.term || '%' OR e.slug_key LIKE q.term || '%')
              AND m.status='published' AND (wanted_build IS NULL OR wanted_build=ANY(m.compatible_builds))
              AND (wanted_php IS NULL OR wanted_php=ANY(m.compatible_php)) AND (NOT free_only OR m.is_free)
            ORDER BY score DESC, e.module_id LIMIT result_limit * 4
        ) hit
        UNION ALL
        SELECT hit.module_id,hit.score - q.penalty * 2
        FROM queries q CROSS JOIN LATERAL (
            SELECT e.module_id, 65 + 10 * ts_rank_cd(e.document,q.needle) + (e.lang=locale)::int AS score
            FROM catalog_search_entries e JOIN modules m ON m.id=e.module_id
            WHERE e.document @@ q.needle AND m.status='published'
              AND (wanted_build IS NULL OR wanted_build=ANY(m.compatible_builds))
              AND (wanted_php IS NULL OR wanted_php=ANY(m.compatible_php)) AND (NOT free_only OR m.is_free)
            ORDER BY score DESC, e.module_id LIMIT result_limit * 4
        ) hit
        UNION ALL
        SELECT hit.module_id,hit.score - q.penalty * 2
        FROM queries q CROSS JOIN LATERAL (
            SELECT e.module_id, 35 + 17 * word_similarity(q.term,e.fuzzy_key) + 4 * word_similarity(q.term,e.title_key) + (e.lang=locale)::int AS score
            FROM catalog_search_entries e JOIN modules m ON m.id=e.module_id
            WHERE length(q.term)>=3 AND q.term <% e.fuzzy_key
              AND (length(q.term)>=4 OR word_similarity(q.term,e.fuzzy_key)>=0.5) AND m.status='published'
              AND (wanted_build IS NULL OR wanted_build=ANY(m.compatible_builds))
              AND (wanted_php IS NULL OR wanted_php=ANY(m.compatible_php)) AND (NOT free_only OR m.is_free)
            ORDER BY q.term <<-> e.fuzzy_key LIMIT result_limit * 4
        ) hit
    )
    SELECT ranked.module_id, max(ranked.score)
    FROM ranked GROUP BY ranked.module_id ORDER BY max(ranked.score) DESC, ranked.module_id
    LIMIT result_limit
$$;
