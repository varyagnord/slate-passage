CREATE OR REPLACE FUNCTION catalog_search_text(value text) RETURNS text
LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE AS $$
    SELECT trim(regexp_replace(
        regexp_replace(
            regexp_replace(
                regexp_replace(
                    regexp_replace(
                        regexp_replace(replace(lower(normalize(value, NFKC)), 'ё', 'е'),
                            '(тинькофф|t[[:space:]‐‑–-]*bank|т[[:space:]‐‑–-]*банк)', 'тбанк', 'g'),
                        '(ю[[:space:]‐‑–-]*([кk]асса|kassa)|yoo?[[:space:]‐‑–-]*kassa)', 'юкасса yookassa', 'g'),
                    'пасс[[:space:]‐‑–-]*ке[йи]с[ыи]?', 'passkeys', 'g'),
                'telegram', 'telegram телеграм', 'g'),
            '54[[:space:]‐‑–-]*фз', '54 фз фискализация', 'g'),
        '[^[:alnum:]]+', ' ', 'g'))
$$;

SELECT catalog_search_refresh(id) FROM modules WHERE status='published';
ANALYZE catalog_search_entries;
ANALYZE catalog_search_lexemes;
