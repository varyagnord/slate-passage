ALTER TABLE module_video_metadata
    ADD COLUMN published_on date,
    ADD COLUMN description text NOT NULL DEFAULT '';
UPDATE module_video_metadata SET refresh_at=least(refresh_at,now());


-- Only source rows and current public translations can appear in the sitemap.
CREATE VIEW public_search_pages AS
WITH sources AS (
    SELECT s.on_docs,s.path,s.source_lang AS lang,
           md5(s.content::text || CASE WHEN m.id IS NULL THEN '' ELSE
             jsonb_build_array(m.status,m.public_archive,m.is_free,m.current_version,m.compatible_builds,
               m.compatible_php,m.license_type,m.cover_url,m.gallery_media,m.changelog_md,m.checkout_ready,
               m.rating_avg,m.reviews_count,module_public_unit_price(m.id,m.price_kopecks))::text END) AS revision,
           coalesce(d.updated_at,greatest(n.updated_at,n.published_at),greatest(b.updated_at,b.published_at),
                    greatest(m.updated_at,m.created_at)) AS lastmod
    FROM public_locale_sources s
    LEFT JOIN modules m ON NOT s.on_docs AND s.path='/module/'||m.slug
    LEFT JOIN modules dm ON s.on_docs AND dm.slug=split_part(s.path,'/',2)
    LEFT JOIN module_docs_pages d ON d.module_id=dm.id AND d.slug=split_part(s.path,'/',3)
    LEFT JOIN site_news n ON NOT s.on_docs AND s.path='/news/'||n.slug
    LEFT JOIN blog_posts b ON NOT s.on_docs AND s.path='/blog/'||b.slug
    WHERE strpos(s.path,'#')=0
)
SELECT on_docs,path,lang,revision,lastmod FROM sources
UNION ALL
SELECT t.on_docs,t.path,t.lang,md5(s.revision||jsonb_build_array(t.title,t.summary,t.body_html)::text),NULL::timestamptz
FROM public_locale_ready t JOIN sources s ON (s.on_docs,s.path)=(t.on_docs,t.path)
WHERE t.lang<>s.lang;

-- Only verified provider metadata can create a video watch page.
CREATE VIEW public_video_reviews AS
SELECT DISTINCT ON (m.slug,v.embed_url) m.slug,
       'video-'||left(translate(encode(sha256(convert_to(v.embed_url,'UTF8')),'base64'),'+/','-_'),16) AS anchor,
       v.published_on,v.title,v.description,v.thumbnail,v.embed_url
FROM modules m
CROSS JOIN LATERAL (
    SELECT entry->>'source_url' AS url
    FROM jsonb_array_elements(m.gallery_media) entry WHERE entry->>'type'='embed'
    UNION SELECT unnest(m.description_videos)
) attached
JOIN module_video_metadata v ON v.source_url=attached.url
WHERE m.status='published' AND NOT m.is_demo AND v.published_on IS NOT NULL
    AND nullif(v.thumbnail,'') IS NOT NULL AND nullif(v.embed_url,'') IS NOT NULL
ORDER BY m.slug,v.embed_url,v.refresh_at DESC;

CREATE TABLE public_indexnow_pages (
    on_docs boolean NOT NULL,
    path text NOT NULL,
    revision text NOT NULL,
    PRIMARY KEY (on_docs,path)
);
CREATE TABLE public_indexnow_jobs (
    on_docs boolean NOT NULL,
    path text NOT NULL,
    revision uuid NOT NULL DEFAULT uuidv7(),
    attempts int NOT NULL DEFAULT 0,
    due_at timestamptz NOT NULL DEFAULT now(),
    last_error text,
    PRIMARY KEY (on_docs,path)
);
CREATE INDEX public_indexnow_due ON public_indexnow_jobs (due_at,on_docs,path);
CREATE TABLE public_indexnow_status (
    on_docs boolean PRIMARY KEY,
    last_accepted_at timestamptz NOT NULL
);
