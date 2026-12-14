-- ============================================================================
-- Мир OpenCart — Миграция 090: SEO-пакеты 1, 2, 3
-- 1) users.author_slug + транслитерация существующих авторов ('alfa_it' -> 'opencarter')
-- 2) media_images.social_preview_ready для отложенной генерации 1200x630 JPG
-- 3) public_locale_texts.updated_at для честного lastmod переводов
-- 4) blog_post_modules для перелинковки Блог <-> Модули
-- 5) Обновление public_locale_sources, public_search_base_pages, public_search_pages
-- ============================================================================

-- 1. Человекопонятный slug профиля автора
ALTER TABLE users ADD COLUMN IF NOT EXISTS author_slug text;

CREATE OR REPLACE FUNCTION seo_transliterate_slug(input text, fallback text)
RETURNS text LANGUAGE plpgsql IMMUTABLE AS $$
DECLARE
    src text := lower(btrim(coalesce(input, '')));
    out_text text := '';
    ch text;
    i int;
    len int;
BEGIN
    len := char_length(src);
    FOR i IN 1..len LOOP
        ch := substr(src, i, 1);
        out_text := out_text || CASE ch
            WHEN 'а' THEN 'a' WHEN 'б' THEN 'b' WHEN 'в' THEN 'v' WHEN 'г' THEN 'g'
            WHEN 'д' THEN 'd' WHEN 'е' THEN 'e' WHEN 'ё' THEN 'e' WHEN 'ж' THEN 'zh'
            WHEN 'з' THEN 'z' WHEN 'и' THEN 'i' WHEN 'й' THEN 'y' WHEN 'к' THEN 'k'
            WHEN 'л' THEN 'l' WHEN 'м' THEN 'm' WHEN 'н' THEN 'n' WHEN 'о' THEN 'o'
            WHEN 'п' THEN 'p' WHEN 'р' THEN 'r' WHEN 'с' THEN 's' WHEN 'т' THEN 't'
            WHEN 'у' THEN 'u' WHEN 'ф' THEN 'f' WHEN 'х' THEN 'kh' WHEN 'ц' THEN 'ts'
            WHEN 'ч' THEN 'ch' WHEN 'ш' THEN 'sh' WHEN 'щ' THEN 'shch' WHEN 'ъ' THEN ''
            WHEN 'ы' THEN 'y' WHEN 'ь' THEN '' WHEN 'э' THEN 'e' WHEN 'ю' THEN 'yu'
            WHEN 'я' THEN 'ya'
            WHEN ' ' THEN '-' WHEN '_' THEN '-' WHEN '.' THEN '-' WHEN '/' THEN '-'
            ELSE CASE WHEN ch ~ '^[a-z0-9-]$' THEN ch ELSE '' END
        END;
    END LOOP;
    out_text := regexp_replace(out_text, '-{2,}', '-', 'g');
    out_text := btrim(out_text, '-');
    IF out_text = '' THEN
        RETURN fallback;
    END IF;
    RETURN left(out_text, 64);
END $$;

DO $$
DECLARE
    rec record;
    candidate text;
    base_slug text;
    suffix int;
BEGIN
    UPDATE users
    SET author_slug = 'opencarter'
    WHERE username = 'alfa_it'
      AND (author_slug IS NULL OR btrim(author_slug) = '')
      AND NOT EXISTS (SELECT 1 FROM users u2 WHERE u2.author_slug = 'opencarter' AND u2.id <> users.id);

    FOR rec IN
        SELECT id, username, display_name
        FROM users
        WHERE is_seller AND (author_slug IS NULL OR btrim(author_slug) = '')
        ORDER BY created_at, id
    LOOP
        base_slug := seo_transliterate_slug(
            coalesce(nullif(btrim(rec.username), ''), rec.display_name),
            'author-' || left(rec.id::text, 8)
        );
        candidate := base_slug;
        suffix := 2;
        WHILE EXISTS (SELECT 1 FROM users u WHERE u.author_slug = candidate AND u.id <> rec.id) LOOP
            candidate := left(base_slug, 56) || '-' || suffix::text;
            suffix := suffix + 1;
        END LOOP;
        UPDATE users SET author_slug = candidate WHERE id = rec.id;
    END LOOP;
END $$;

CREATE OR REPLACE FUNCTION assign_user_author_slug() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    base_slug text;
    candidate text;
    suffix int := 2;
BEGIN
    IF NEW.is_seller AND (NEW.author_slug IS NULL OR btrim(NEW.author_slug) = '') THEN
        IF NEW.username = 'alfa_it' AND NOT EXISTS (SELECT 1 FROM users WHERE author_slug = 'opencarter' AND id <> NEW.id) THEN
            NEW.author_slug := 'opencarter';
        ELSE
            base_slug := seo_transliterate_slug(
                coalesce(nullif(btrim(NEW.username), ''), NEW.display_name),
                'author-' || left(NEW.id::text, 8)
            );
            candidate := base_slug;
            WHILE EXISTS (SELECT 1 FROM users WHERE author_slug = candidate AND id <> NEW.id) LOOP
                candidate := left(base_slug, 56) || '-' || suffix::text;
                suffix := suffix + 1;
            END LOOP;
            NEW.author_slug := candidate;
        END IF;
    END IF;
    RETURN NEW;
END $$;

DROP TRIGGER IF EXISTS trg_users_author_slug ON users;
CREATE TRIGGER trg_users_author_slug
BEFORE INSERT OR UPDATE OF is_seller, seller_status, username, author_slug ON users
FOR EACH ROW EXECUTE FUNCTION assign_user_author_slug();

CREATE UNIQUE INDEX IF NOT EXISTS idx_users_author_slug
    ON users (author_slug) WHERE author_slug IS NOT NULL;

-- 2. Флаг готовности 1200x630 соцпревью в таблице медиа
ALTER TABLE media_images
    ADD COLUMN IF NOT EXISTS social_preview_ready boolean NOT NULL DEFAULT false;

-- 3. Таймстамп обновления переведённых текстов для честного <lastmod>
ALTER TABLE public_locale_texts
    ADD COLUMN IF NOT EXISTS updated_at timestamptz NOT NULL DEFAULT now();

-- 4. Связь статей блога с рекомендуемыми модулями (многие-ко-многим)
CREATE TABLE IF NOT EXISTS blog_post_modules (
    post_id uuid NOT NULL REFERENCES blog_posts(id) ON DELETE CASCADE,
    module_id uuid NOT NULL REFERENCES modules(id) ON DELETE CASCADE,
    sort_order int NOT NULL DEFAULT 0,
    PRIMARY KEY (post_id, module_id)
);

CREATE INDEX IF NOT EXISTS idx_blog_post_modules_module
    ON blog_post_modules (module_id, sort_order);

-- 5. Источники публичных страниц для переводов и sitemap:
--    - исключаем архивные модули с 301-преемником (successor)
--    - включаем профили одобренных авторов /authors/{slug}
CREATE OR REPLACE VIEW public_locale_sources AS
    SELECT false AS on_docs, '/module/'||m.slug AS path, 'ru'::text AS source_lang,
           jsonb_build_object('title',m.title,'summary',m.short_summary,'html',m.description_html) AS content
    FROM modules m
    WHERE NOT m.is_demo AND (
        m.status='published'
        OR (
            m.status='archived' AND m.public_archive AND NOT EXISTS (
                SELECT 1 FROM module_alternatives ma
                WHERE ma.source_id=m.id AND ma.decision='successor'
            )
        )
    )
    UNION ALL
    SELECT false,'/catalog/'||c.slug,'ru',jsonb_build_object('title',c.name_ru,'summary',c.description)
    FROM categories c WHERE c.published AND EXISTS (
        SELECT 1 FROM modules m WHERE m.status='published' AND NOT m.is_demo AND
        (m.category_id=c.id OR EXISTS (SELECT 1 FROM module_extra_categories x WHERE x.module_id=m.id AND x.category_id=c.id)))
    UNION ALL
    SELECT false,'/authors/'||u.author_slug,'ru',
           jsonb_build_object('title',u.display_name,'summary',u.bio)
    FROM users u
    WHERE u.is_seller AND u.seller_status='approved' AND NOT u.is_anonymized AND nullif(btrim(u.author_slug),'') IS NOT NULL
    UNION ALL
    SELECT false,'/blog/'||p.slug,p.source_lang,
           jsonb_build_object('title',t.title,'summary',t.excerpt,'html',t.content_html)
    FROM blog_posts p JOIN blog_post_translations t ON t.post_id=p.id AND t.lang=p.source_lang
    WHERE p.is_published AND p.published_at<=now()
    UNION ALL
    SELECT false,'/news/'||n.slug,'ru',jsonb_build_object('title',n.title,'summary',n.excerpt,'html',n.content_html)
    FROM site_news n WHERE n.published_at<=now()
    UNION ALL
    SELECT true,'/'||m.slug||'/'||d.slug,'ru',
           jsonb_build_object('title',d.title,'html',d.content_html)
    FROM modules m JOIN module_docs_pages d ON d.module_id=m.id
    WHERE (m.status='published' OR (m.status='archived' AND m.public_archive)) AND d.is_published AND NOT m.is_demo
    UNION ALL SELECT false,'/forum/'||c.slug,'ru',jsonb_build_object('title',c.title,'summary',c.description)
    FROM forum_categories c
    UNION ALL SELECT false,'/forum/'||c.slug||'/'||t.slug,t.source_lang,jsonb_build_object('title',t.title,'html',t.body_html)
    FROM forum_topics t JOIN forum_categories c ON c.id=t.category_id WHERE NOT t.hidden
    UNION ALL SELECT false,'/forum/'||c.slug||'/'||t.slug||'#post-'||p.id,p.source_lang,jsonb_build_object('title',t.title,'html',p.body_html)
    FROM forum_posts p JOIN forum_topics t ON t.id=p.topic_id JOIN forum_categories c ON c.id=t.category_id WHERE NOT p.hidden AND NOT t.hidden;

-- 6. Базовое представление индексируемых страниц с реальным lastmod для категорий, авторов, форума и переводов
CREATE OR REPLACE VIEW public_search_base_pages AS
WITH sources AS (
    SELECT s.on_docs, s.path, s.source_lang AS lang,
           md5(s.content::text || CASE WHEN m.id IS NULL THEN '' ELSE
             jsonb_build_array(m.status,m.public_archive,m.is_free,m.current_version,m.compatible_builds,
               m.compatible_php,m.license_type,m.cover_url,m.gallery_media,m.changelog_md,m.checkout_ready,
               m.rating_avg,m.reviews_count,module_public_unit_price(m.id,m.price_kopecks))::text END) AS revision,
           coalesce(
               d.updated_at,
               greatest(n.updated_at, n.published_at),
               greatest(b.updated_at, b.published_at),
               greatest(m.updated_at, m.created_at),
               cat_agg.lastmod,
               author_agg.lastmod,
               coalesce(ft.last_post_at, ft.created_at),
               fc_agg.lastmod
           ) AS lastmod
    FROM public_locale_sources s
    LEFT JOIN modules m ON NOT s.on_docs AND s.path='/module/'||m.slug
    LEFT JOIN modules dm ON s.on_docs AND dm.slug=split_part(s.path,'/',2)
    LEFT JOIN module_docs_pages d ON d.module_id=dm.id AND d.slug=split_part(s.path,'/',3)
    LEFT JOIN site_news n ON NOT s.on_docs AND s.path='/news/'||n.slug
    LEFT JOIN blog_posts b ON NOT s.on_docs AND s.path='/blog/'||b.slug
    LEFT JOIN LATERAL (
        SELECT max(greatest(cm.updated_at, cm.created_at)) AS lastmod
        FROM categories c
        JOIN modules cm ON cm.status='published' AND NOT cm.is_demo AND (
            cm.category_id=c.id OR EXISTS (SELECT 1 FROM module_extra_categories x WHERE x.module_id=cm.id AND x.category_id=c.id)
        )
        WHERE NOT s.on_docs AND s.path='/catalog/'||c.slug
    ) cat_agg ON NOT s.on_docs AND s.path LIKE '/catalog/%'
    LEFT JOIN LATERAL (
        SELECT greatest(u.updated_at, max(greatest(am.updated_at, am.created_at))) AS lastmod
        FROM users u
        LEFT JOIN modules am ON am.seller_id=u.id AND am.status='published' AND NOT am.is_demo
        WHERE NOT s.on_docs AND s.path='/authors/'||u.author_slug
        GROUP BY u.id, u.updated_at
    ) author_agg ON NOT s.on_docs AND s.path LIKE '/authors/%'
    LEFT JOIN forum_categories fc ON NOT s.on_docs AND s.path LIKE '/forum/%'
        AND split_part(s.path,'/',4)='' AND fc.slug=split_part(s.path,'/',3)
    LEFT JOIN LATERAL (
        SELECT max(coalesce(ft2.last_post_at, ft2.created_at)) AS lastmod
        FROM forum_topics ft2
        WHERE fc.id IS NOT NULL AND ft2.category_id=fc.id AND NOT ft2.hidden
    ) fc_agg ON fc.id IS NOT NULL
    LEFT JOIN forum_categories ftc ON NOT s.on_docs AND s.path LIKE '/forum/%/%'
        AND ftc.slug=split_part(s.path,'/',3)
    LEFT JOIN forum_topics ft ON ftc.id IS NOT NULL AND ft.category_id=ftc.id
        AND ft.slug=split_part(s.path,'/',4) AND NOT ft.hidden
    WHERE strpos(s.path,'#')=0
)
SELECT on_docs, path, lang, revision, lastmod FROM sources
UNION ALL
SELECT t.on_docs, t.path, t.lang,
       md5(s.revision || jsonb_build_array(t.title,t.summary,t.body_html)::text),
       greatest(s.lastmod, lt.updated_at, bt.updated_at)
FROM public_locale_ready t
JOIN sources s ON (s.on_docs, s.path)=(t.on_docs, t.path)
LEFT JOIN public_locale_texts lt ON lt.on_docs=t.on_docs AND lt.path=t.path AND lt.lang=t.lang
LEFT JOIN blog_posts bp ON NOT t.on_docs AND t.path='/blog/'||bp.slug
LEFT JOIN blog_post_translations bt ON bt.post_id=bp.id AND bt.lang=t.lang
WHERE t.lang<>s.lang;

CREATE OR REPLACE VIEW public_search_pages AS
SELECT p.on_docs, p.path, p.lang,
       CASE WHEN e.module_id IS NULL THEN p.revision ELSE
         md5(p.revision || jsonb_build_array(e.search_title,e.search_description,e.faq)::text)
       END AS revision,
       greatest(p.lastmod, e.updated_at) AS lastmod
FROM public_search_base_pages p
LEFT JOIN modules m ON NOT p.on_docs AND p.path='/module/'||m.slug
LEFT JOIN module_editorial e ON e.module_id=m.id AND e.lang=p.lang;
