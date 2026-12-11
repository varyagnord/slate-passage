-- Keep typo/prefix recall; rank matching product names and supported tasks above incidental words.
ALTER FUNCTION catalog_search_matches(text[],text,text,text,boolean,integer)
    RENAME TO catalog_search_lexical_matches;

CREATE TABLE catalog_search_phrases (
    module_id uuid NOT NULL REFERENCES modules ON DELETE CASCADE,
    phrase text NOT NULL CHECK (phrase <> ''),
    PRIMARY KEY (phrase,module_id)
);
INSERT INTO catalog_search_phrases(module_id,phrase)
SELECT m.id,catalog_search_text(p.phrase) FROM (VALUES
 ('tbank-acquiring',ARRAY['Т-Банк','Тинькофф','Tinkoff','Тинькоф','T-Pay','СБП','эквайринг','принимать оплату картой','принимать платежи от покупателей','оплата банковской картой','оплата по QR','карты и СБП','оплата картой','платежный шлюз']),
 ('strizh',ARRAY['Стриж','Passkeys','авторизация','социальный вход','вход через ВК','войти без пароля']),
 ('easychat-opencart',ARRAY['EasyChat','онлайн чат','чат поддержки','чат с оператором','виджет чата','ответы оператора']),
 ('indexnow',ARRAY['IndexNow','индекс нау','уведомить поисковые системы','переобход страниц']),
 ('google-indexing-api',ARRAY['Google Indexing','Google Indexing API','индексация вакансий','индексация прямых трансляций']),
 ('sapsan',ARRAY['Сапсан','массовое редактирование','массово изменить цены','редактор товаров'])
) AS pset(slug,phrases) JOIN modules m ON m.slug=pset.slug
CROSS JOIN LATERAL unnest(pset.phrases) p(phrase) ON CONFLICT DO NOTHING;

CREATE FUNCTION catalog_search_matches(terms text[], locale text, wanted_build text, wanted_php text,
 free_only boolean, result_limit integer) RETURNS TABLE(module_id uuid, rank real)
LANGUAGE sql STABLE PARALLEL SAFE SET jit=off AS $$
 WITH input AS MATERIALIZED (
    SELECT catalog_search_text(term) AS term, pos FROM unnest(terms) WITH ORDINALITY AS q(term,pos)
 ), tokens AS (
    SELECT term,pos,tsvector_to_array(to_tsvector('russian',term)) AS words FROM input WHERE term<>''
 ), matches AS (
    SELECT l.module_id,l.rank FROM catalog_search_lexical_matches(terms,locale,wanted_build,wanted_php,free_only,result_limit) l
    UNION ALL
    SELECT p.module_id,(CASE WHEN t.term=p.phrase THEN 180 ELSE 130 END
              + least(length(p.phrase),36)*0.1 - (pos-1)*2)::real
    FROM tokens t JOIN catalog_search_phrases p ON
      strpos(' '||t.term||' ',' '||p.phrase||' ')>0 OR
      (length(p.phrase)>4 AND strpos(p.phrase,' ')>0 AND
        t.words @> tsvector_to_array(to_tsvector('russian',p.phrase)))
    JOIN modules m ON m.id=p.module_id AND m.status='published'
    WHERE (wanted_build IS NULL OR wanted_build=ANY(m.compatible_builds))
      AND (wanted_php IS NULL OR wanted_php=ANY(m.compatible_php)) AND (NOT free_only OR m.is_free)
 )
 SELECT module_id,max(rank) FROM matches GROUP BY module_id ORDER BY max(rank) DESC,module_id LIMIT result_limit
$$;
