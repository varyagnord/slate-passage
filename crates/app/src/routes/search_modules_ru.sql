WITH hits AS MATERIALIZED (
 SELECT hit.module_id,hit.rank FROM catalog_search_matches($1,$2,$3,$4,$5,
   CASE WHEN $6::text IS NULL THEN least($7*3,96) ELSE 96 END) hit
), ranked AS MATERIALIZED (
 SELECT m.id, m.slug, m.title, m.short_summary, coalesce(localized_art(m.id,'ru','wide'),m.cover_url) AS cover_url, m.price_kopecks, m.compatible_builds,
        h.rank * coalesce(lp.weight,100) / 100.0 AS score
 FROM hits h
 JOIN LATERAL (SELECT id,slug,title,short_summary,cover_url,price_kopecks,compatible_builds
   FROM modules WHERE id=h.module_id AND status='published'
     AND catalog_search_preset(compatible_builds,is_free,$6)
     AND ($3::text IS NULL OR $3=ANY(compatible_builds))
     AND ($4::text IS NULL OR $4=ANY(compatible_php)) AND (NOT $5::boolean OR is_free)
   LIMIT 1) m ON true
 LEFT JOIN listing_policy lp ON lp.module_id=m.id
 ORDER BY score DESC NULLS LAST,m.slug LIMIT $7
)
SELECT m.slug,m.title,m.short_summary AS summary,
       CASE WHEN image.frame_count>1 THEN
            CASE WHEN image.poster_ready THEN '/media/images/'||image.id||'-poster.avif' END
            ELSE m.cover_url END AS cover_url,
       module_public_unit_price(m.id,m.price_kopecks) AS price, m.compatible_builds
FROM ranked m
LEFT JOIN media_images image ON image.id=substring(m.cover_url from '^/media/images/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})[.][a-z]+$')::uuid
ORDER BY score DESC NULLS LAST,m.slug;
