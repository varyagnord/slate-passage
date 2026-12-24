SELECT jsonb_build_object(
 'chapter',(SELECT d.slug FROM module_docs_pages d WHERE d.module_id=m.id AND d.is_published ORDER BY d.sort_order,d.slug LIMIT 1), 'slug',m.slug,'title',m.title,'author',u.display_name,'cover',m.cover_url,
 'price',module_public_unit_price(m.id,m.price_kopecks),'regular',m.price_kopecks,
 'version',m.current_version,'builds',m.compatible_builds,'rating',m.rating_avg,'reviews',m.reviews_count,
 'saved',f.price,'old',f.version,'note',f.note,'watch',f.watches,'cadence',f.cadence,
 'related',coalesce((SELECT jsonb_agg(pair) FROM (SELECT r.slug,r.title FROM favorite_pairs p JOIN modules r ON r.id=p.rhs WHERE p.lhs=m.id AND r.status='published' AND NOT r.is_demo ORDER BY support DESC LIMIT 3) pair),'[]'::jsonb),
 'owned',EXISTS(SELECT FROM license_grants l WHERE l.buyer_id=$1 AND l.module_id=m.id AND l.status IN ('active','pending_domain','grace') AND (expires_at IS NULL OR expires_at>now())),
 'groups',ARRAY(SELECT collection_id FROM favorite_members i WHERE i.user_id=$1 AND i.module_id=m.id)
)
FROM modules m JOIN users u ON u.id=m.seller_id
LEFT JOIN customer_favorites f ON f.module_id=m.id AND f.user_id=$1
WHERE m.status='published' AND NOT m.is_demo AND
 m.id IN (SELECT module_id FROM customer_favorites WHERE user_id=$1 UNION ALL SELECT id FROM modules WHERE $1::uuid IS NULL AND slug=ANY($2::text[]))
ORDER BY f.saved_at DESC,array_position($2,m.slug);
